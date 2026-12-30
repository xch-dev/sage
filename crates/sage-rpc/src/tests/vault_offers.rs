//! Offers of a vault, made, taken, listed and cancelled through the same endpoints as others.

use anyhow::Result;
use chia_wallet_sdk::{driver::decode_offer, utils::Address};
use sage_api::{
    Amount, CancelOffer, CancelOffers, CoinJson, CoinSpendJson, DeleteOffer, GetOffer,
    GetReservedCoins, GetSyncStatus, GetVault, ImportOffer, Login, MakeOffer, MakeOfferResponse,
    MakePartialOffer, OfferAmount, OfferRecord, OfferRecordStatus, OutputPurpose, SendXch,
    SignCoinSpends, SpendBundleJson, TakeBackReservedCoins, TakeOffer, TransactionSummary,
    VaultOfferMode, ViewCoinSpends,
};
use sage_database::VaultConfig;
use sage_wallet::{SyncEvent, vault_p2_puzzle_hash};
use tokio::time::sleep;

use super::{
    vault_transactions::submit_from_app,
    vaults::{
        WAIT, connected_app, create_vault, import, mnemonic, secret_key, unix_time, vault_id,
        wait_until_confirmed,
    },
    *,
};

/// An app with a vault that nobody has used yet, which is open, and a wallet that can take its
/// offers. Returns their fingerprints.
pub(super) async fn setup() -> Result<(TestApp, u32, u32)> {
    let mut app = connected_app().await?;
    let config = VaultConfig::new(secret_key(1).public_key(), secret_key(2).public_key(), WAIT);
    let launcher_id = create_vault(&app, &config, &[]).await?;

    {
        let mut sim = app.sim.lock().await;
        for amount in [1000, 2000] {
            sim.new_coin(vault_p2_puzzle_hash(launcher_id, 0), amount);
        }
    }

    // This also announces the blocks before it.
    let bob = app.setup_bls(10_000).await?;
    let vault = app
        .import_vault(import(vault_id(launcher_id), Some(mnemonic(1))))
        .await?
        .fingerprint;
    wait_until_confirmed(&app, 3000).await?;

    Ok((app, vault, bob))
}

fn xch(amount: u64) -> OfferAmount {
    OfferAmount {
        asset_id: None,
        hidden_puzzle_hash: None,
        amount: Amount::u64(amount),
    }
}

/// Offers 500 for 200. It never expires if there's no expiration.
async fn make(
    app: &TestApp,
    expires_at_second: Option<u64>,
    reserve_coins: Option<bool>,
) -> Result<MakeOfferResponse> {
    let never_expires = expires_at_second.is_none();
    make_with(app, expires_at_second, Some(never_expires), reserve_coins).await
}

async fn make_with(
    app: &TestApp,
    expires_at_second: Option<u64>,
    never_expires: Option<bool>,
    reserve_coins: Option<bool>,
) -> Result<MakeOfferResponse> {
    make_for(
        app,
        xch(200),
        expires_at_second,
        never_expires,
        reserve_coins,
    )
    .await
}

async fn make_for(
    app: &TestApp,
    requested: OfferAmount,
    expires_at_second: Option<u64>,
    never_expires: Option<bool>,
    reserve_coins: Option<bool>,
) -> Result<MakeOfferResponse> {
    app.make_offer(MakeOffer {
        require_explicit_terms: false,
        confirmed_handles: Vec::new(),
        requested_assets: vec![requested],
        offered_assets: vec![xch(500)],
        fee: Amount::u64(0),
        receive_address: None,
        expires_at_second,
        never_expires,
        auto_import: true,
        coin_ids: None,
        pre_split_fee: None,
        pre_split_fee_per_cost: None,
        reserve_coins,
    })
    .await
}

/// Issues a token to the wallet that isn't a vault, and returns its ID.
async fn issue(app: &mut TestApp, bob: u32) -> Result<String> {
    app.login(Login { fingerprint: bob }).await?;
    app.issue_cat(IssueCat {
        name: "Offered".to_string(),
        ticker: "OFR".to_string(),
        amount: Amount::u64(1000),
        revocable: false,
        fee: Amount::u64(0),
        auto_submit: true,
        fee_per_cost: None,
    })
    .await?;
    app.consume_until(|event| matches!(event, SyncEvent::CoinsUpdated))
        .await;
    wait_until_confirmed(app, 9000).await?;
    Ok(app.get_cats(GetCats {}).await?.cats[0]
        .asset_id
        .clone()
        .expect("an asset ID"))
}

async fn wait_for_token(app: &TestApp, asset_id: &str, balance: u64) -> Result<()> {
    timeout(Duration::from_secs(30), async {
        loop {
            let token = app
                .get_token(GetToken {
                    asset_id: Some(asset_id.to_string()),
                })
                .await?
                .token;

            if token.is_some_and(|token| token.balance == Amount::u64(balance)) {
                return Ok(());
            }

            sleep(Duration::from_millis(100)).await;
        }
    })
    .await?
}

/// What an offer's maker signed, without the payments that it asks for.
fn spent_by_offer(offer: &str) -> Result<SpendBundleJson> {
    let bundle = decode_offer(offer)?;
    let coin_spends = bundle
        .coin_spends
        .iter()
        .filter(|spend| spend.coin.parent_coin_info != Bytes32::default())
        .map(|spend| CoinSpendJson {
            coin: CoinJson {
                parent_coin_info: hex::encode(spend.coin.parent_coin_info),
                puzzle_hash: hex::encode(spend.coin.puzzle_hash),
                amount: Amount::u64(spend.coin.amount),
            },
            puzzle_reveal: hex::encode(&spend.puzzle_reveal),
            solution: hex::encode(&spend.solution),
        })
        .collect();

    Ok(SpendBundleJson {
        coin_spends,
        aggregated_signature: hex::encode(bundle.aggregated_signature.to_bytes()),
    })
}

async fn offer(app: &TestApp, offer_id: &str) -> Result<OfferRecord> {
    Ok(app
        .get_offer(GetOffer {
            offer_id: offer_id.to_string(),
        })
        .await?
        .offer)
}

async fn wait_for_status(app: &TestApp, offer_id: &str, status: OfferRecordStatus) -> Result<()> {
    timeout(Duration::from_secs(30), async {
        while offer(app, offer_id).await?.status != status {
            sleep(Duration::from_millis(100)).await;
        }
        Ok(())
    })
    .await?
}

async fn wait_for_balance(app: &TestApp, balance: u64) -> Result<()> {
    timeout(Duration::from_secs(30), async {
        while app
            .get_sync_status(GetSyncStatus {})
            .await?
            .selectable_balance
            != Amount::u64(balance)
        {
            sleep(Duration::from_millis(100)).await;
        }
        Ok(())
    })
    .await?
}

async fn take(app: &TestApp, offer: &str) -> Result<()> {
    app.take_offer(TakeOffer {
        offer: offer.to_string(),
        amount: None,
        fee: Amount::u64(0),
        fee_per_cost: None,
        auto_submit: true,
    })
    .await?;
    Ok(())
}

async fn offer_mode(app: &TestApp) -> Result<Option<VaultOfferMode>> {
    Ok(app.get_vault(GetVault {}).await?.vault.offer_mode)
}

/// Sends 100 without a fee.
async fn use_vault(app: &TestApp) -> Result<()> {
    app.send_xch(SendXch {
        address: Address::new(Bytes32::new([1; 32]), "txch".to_string()).encode()?,
        amount: Amount::u64(100),
        fee: Amount::u64(0),
        fee_per_cost: None,
        deduct_fee: false,
        coin_ids: None,
        memos: Vec::new(),
        clawback: None,
        confirmed_handles: Vec::new(),
        auto_submit: true,
    })
    .await?;
    Ok(())
}

/// Uses the vault, which leaves it with 2900. Its newest coin syncs after its balance does.
async fn allow_normal_offers(app: &TestApp) -> Result<()> {
    use_vault(app).await?;
    wait_until_confirmed(app, 2900).await?;

    timeout(Duration::from_secs(30), async {
        while offer_mode(app).await? != Some(VaultOfferMode::Normal) {
            sleep(Duration::from_millis(100)).await;
        }
        Ok(())
    })
    .await?
}

#[tokio::test]
async fn reviewed_reservations_are_never_silently_changed() -> Result<()> {
    let (app, _, _) = setup().await?;
    // A review from before a key change did not authorize the first-use transaction.
    assert_eq!(offer_mode(&app).await?, Some(VaultOfferMode::NotUsedYet));
    let error = make(&app, None, Some(false)).await.unwrap_err();
    assert!(
        error.to_string().contains("reservation requirements"),
        "{error}"
    );
    assert!(
        app.get_reserved_coins(GetReservedCoins {})
            .await?
            .coins
            .is_empty()
    );

    // A reservation approved before first use must still be made after it.
    let approved = app.sage.read().await.reserves_offer_coins(None).await?;
    assert!(approved);
    allow_normal_offers(&app).await?;
    let made = make(&app, None, Some(approved)).await?;
    assert!(made.reserved_coins);
    assert!(made.pre_split_transaction_id.is_some());
    Ok(())
}

#[tokio::test]
async fn exact_vault_coins_still_pay_the_fixed_reservation_fee() -> Result<()> {
    let (app, _, _) = setup().await?;
    // One coin covers the offered 997 and the offer fee of 3 exactly. Reserving
    // it still pays 5 before anyone takes the offer.
    let made = app
        .make_offer(MakeOffer {
            require_explicit_terms: true,
            confirmed_handles: Vec::new(),
            requested_assets: vec![xch(200)],
            offered_assets: vec![xch(997)],
            fee: Amount::u64(3),
            receive_address: None,
            expires_at_second: None,
            never_expires: None,
            auto_import: true,
            coin_ids: None,
            pre_split_fee: Some(Amount::u64(5)),
            pre_split_fee_per_cost: None,
            reserve_coins: Some(true),
        })
        .await?;
    assert!(made.reserved_coins);
    assert!(made.pre_split_transaction_id.is_some());
    wait_for_status(&app, &made.offer_id, OfferRecordStatus::Active).await?;
    wait_until_confirmed(&app, 1_995).await?;
    let coins = app.get_reserved_coins(GetReservedCoins {}).await?.coins;
    assert_eq!(coins.len(), 1);
    assert_eq!(coins[0].amount, Amount::u64(1_000));
    Ok(())
}

#[tokio::test]
async fn unreadable_vault_offer_still_requires_cancellation() -> Result<()> {
    let (app, _, _) = setup().await?;
    let wallet = app.sage.read().await.wallet()?;
    let id = Bytes32::new([9; 32]);
    let mut tx = wallet.db.tx().await?;
    tx.insert_offer(sage_database::OfferRow {
        offer_id: id,
        encoded_offer: "offer1damaged".to_string(),
        expiration_height: None,
        expiration_timestamp: None,
        fee: 0,
        status: sage_database::OfferStatus::Active,
        inserted_timestamp: 1,
    })
    .await?;
    tx.commit().await?;
    let record = offer(&app, &hex::encode(id)).await?;
    assert!(matches!(record.status, OfferRecordStatus::Active));
    assert!(
        record.reserved_coins,
        "changing keys might not end this offer"
    );
    Ok(())
}

#[tokio::test]
async fn test_reserved_vault_offer() -> Result<()> {
    let (app, vault, bob) = setup().await?;

    // A vault's first spend can't be moved, so its offers reserve their coins until then.
    assert_eq!(offer_mode(&app).await?, Some(VaultOfferMode::NotUsedYet));
    let made = make(&app, Some(unix_time()? + 3600), None).await?;
    assert!(made.reserved_coins);
    assert!(made.pre_split_transaction_id.is_some());
    wait_for_status(&app, &made.offer_id, OfferRecordStatus::Active).await?;
    assert!(offer(&app, &made.offer_id).await?.reserved_coins);
    wait_until_confirmed(&app, 2500).await?;

    let coins = app.get_reserved_coins(GetReservedCoins {}).await?.coins;
    assert_eq!(coins.len(), 1);
    assert_eq!(coins[0].amount, Amount::u64(500));
    assert_eq!(coins[0].offer_id.as_ref(), Some(&made.offer_id));

    // Using the vault doesn't get in the way.
    use_vault(&app).await?;
    wait_until_confirmed(&app, 2400).await?;

    app.login(Login { fingerprint: bob }).await?;
    take(&app, &made.offer).await?;
    wait_until_confirmed(&app, 10_300).await?;

    app.login(Login { fingerprint: vault }).await?;
    wait_for_status(&app, &made.offer_id, OfferRecordStatus::Completed).await?;
    wait_for_balance(&app, 2600).await?;
    let coins = app.get_reserved_coins(GetReservedCoins {}).await?.coins;
    assert!(coins.is_empty());

    Ok(())
}

#[tokio::test]
async fn test_normal_vault_offer() -> Result<()> {
    let (app, vault, bob) = setup().await?;
    allow_normal_offers(&app).await?;

    // It only has to expire if the user wants it to.
    let made = make(&app, None, None).await?;
    assert!(!made.reserved_coins);
    assert!(made.pre_split_transaction_id.is_none());
    let record = offer(&app, &made.offer_id).await?;
    assert_eq!(record.status, OfferRecordStatus::Active);
    assert_eq!(record.summary.expiration_timestamp, None);
    assert!(!record.reserved_coins);

    // Nobody has taken it yet, so it isn't known who gets what it offers.
    let summary = app
        .view_coin_spends(ViewCoinSpends {
            coin_spends: spent_by_offer(&made.offer)?.coin_spends,
            for_signing: false,
        })
        .await?
        .summary;
    assert!(summary.unidentified.is_empty());
    let purposes = summary
        .inputs
        .into_iter()
        .flat_map(|input| input.outputs)
        .map(|output| (output.receiving, output.purpose))
        .collect::<Vec<_>>();
    assert!(purposes.contains(&(false, Some(OutputPurpose::Trade))));
    assert!(purposes.contains(&(true, None)));
    assert_eq!(purposes.len(), 2);

    // The vault can't take its own offer, since it can only be spent once in a transaction.
    let error = take(&app, &made.offer).await.unwrap_err();
    assert!(error.to_string().contains("its own offer"), "{error}");

    app.cancel_offer(CancelOffer {
        offer_id: made.offer_id.clone(),
        fee: Amount::u64(10),
        auto_submit: true,
        coin_ids: None,
        fee_per_cost: None,
    })
    .await?;
    wait_for_status(&app, &made.offer_id, OfferRecordStatus::Cancelled).await?;
    wait_until_confirmed(&app, 2890).await?;

    // If nothing is said about it, a vault's offer expires in 7 days.
    let week = 7 * 24 * 60 * 60;
    let earliest = unix_time()? + week;
    let made = make_with(&app, None, None, None).await?;
    let expires_at = offer(&app, &made.offer_id)
        .await?
        .summary
        .expiration_timestamp
        .expect("an expiration");
    assert!((earliest..=unix_time()? + week).contains(&expires_at));

    app.login(Login { fingerprint: bob }).await?;
    take(&app, &made.offer).await?;
    wait_until_confirmed(&app, 10_300).await?;

    app.login(Login { fingerprint: vault }).await?;
    wait_for_status(&app, &made.offer_id, OfferRecordStatus::Completed).await?;
    wait_for_balance(&app, 2590).await?;

    Ok(())
}

/// Splitting the coins first uses the vault, but that doesn't cancel the offer.
#[tokio::test]
async fn test_normal_vault_offer_with_split_coins() -> Result<()> {
    let (app, _vault, _bob) = setup().await?;
    allow_normal_offers(&app).await?;

    let made = app
        .make_offer(MakeOffer {
            require_explicit_terms: false,
            confirmed_handles: Vec::new(),
            requested_assets: vec![xch(200)],
            offered_assets: vec![xch(500)],
            fee: Amount::u64(0),
            receive_address: None,
            expires_at_second: None,
            never_expires: None,
            auto_import: true,
            coin_ids: None,
            pre_split_fee: Some(Amount::u64(0)),
            pre_split_fee_per_cost: None,
            reserve_coins: Some(false),
        })
        .await?;
    assert!(!made.reserved_coins);
    assert!(made.pre_split_transaction_id.is_some());
    wait_for_status(&app, &made.offer_id, OfferRecordStatus::Active).await?;

    wait_for_balance(&app, 2400).await?;

    app.cancel_offer(CancelOffer {
        offer_id: made.offer_id.clone(),
        fee: Amount::u64(0),
        auto_submit: true,
        coin_ids: None,
        fee_per_cost: None,
    })
    .await?;
    wait_for_status(&app, &made.offer_id, OfferRecordStatus::Cancelled).await?;
    wait_for_balance(&app, 2900).await?;

    Ok(())
}

#[tokio::test]
async fn cancelling_two_reserved_offers_charges_the_reviewed_batch_fee() -> Result<()> {
    let (app, _, _) = setup().await?;
    let mut offer_ids = Vec::new();
    for remaining in [2500, 2000] {
        let made = make(&app, None, Some(true)).await?;
        wait_for_status(&app, &made.offer_id, OfferRecordStatus::Active).await?;
        wait_until_confirmed(&app, remaining).await?;
        offer_ids.push(made.offer_id);
    }
    let preview = app
        .cancel_offers(CancelOffers {
            offer_ids: offer_ids.clone(),
            fee: Amount::u64(5),
            fee_per_cost: None,
            coin_ids: None,
            auto_submit: false,
        })
        .await?;
    assert_eq!(preview.summary.fee, Amount::u64(10));
    app.sign_coin_spends(SignCoinSpends {
        coin_spends: preview.coin_spends,
        aggregated_signature: None,
        auto_submit: true,
        partial: false,
    })
    .await?;
    for id in offer_ids {
        wait_for_status(&app, &id, OfferRecordStatus::Cancelled).await?;
    }
    wait_until_confirmed(&app, 2990).await?;
    assert!(
        app.get_reserved_coins(GetReservedCoins {})
            .await?
            .coins
            .is_empty()
    );
    Ok(())
}

/// The coins of an offer can be found and taken back even without the offer.
#[tokio::test]
async fn test_take_back_reserved_coins() -> Result<()> {
    let (app, _vault, _bob) = setup().await?;
    let made = make(&app, None, Some(true)).await?;
    wait_for_status(&app, &made.offer_id, OfferRecordStatus::Active).await?;
    wait_until_confirmed(&app, 2500).await?;

    let coins = app.get_reserved_coins(GetReservedCoins {}).await?.coins;
    let coin_ids: Vec<String> = coins.into_iter().map(|coin| coin.coin_id).collect();
    let take_back = |coin_ids: Vec<String>| TakeBackReservedCoins {
        coin_ids,
        fee: Amount::u64(5),
        fee_per_cost: None,
        auto_submit: false,
    };

    let other = hex::encode([7; 32]);
    app.take_back_reserved_coins(take_back(vec![other]))
        .await
        .unwrap_err();

    let response = app
        .take_back_reserved_coins(take_back(coin_ids.clone()))
        .await?;
    assert_eq!(response.summary.fee, Amount::u64(5));
    assert!(
        response
            .summary
            .inputs
            .iter()
            .any(|input| input.coin_id == coin_ids[0])
    );

    app.sign_coin_spends(SignCoinSpends {
        coin_spends: response.coin_spends,
        aggregated_signature: None,
        auto_submit: true,
        partial: false,
    })
    .await?;
    wait_for_status(&app, &made.offer_id, OfferRecordStatus::Cancelled).await?;
    wait_until_confirmed(&app, 2995).await?;
    let coins = app.get_reserved_coins(GetReservedCoins {}).await?.coins;
    assert!(coins.is_empty());

    // It's still possible to look at it again.
    app.import_offer(ImportOffer {
        offer: made.offer.clone(),
    })
    .await?;

    Ok(())
}

/// What it asks for can't be run like a normal spend, which can't get in the way of any of this.
#[tokio::test]
async fn test_vault_offer_for_a_token() -> Result<()> {
    let (mut app, vault, bob) = setup().await?;
    let asset_id = issue(&mut app, bob).await?;
    app.login(Login { fingerprint: vault }).await?;
    allow_normal_offers(&app).await?;

    let requested = OfferAmount {
        asset_id: Some(asset_id.clone()),
        ..xch(200)
    };
    for (index, reserve_coins) in (1..).zip([false, true]) {
        let made = make_for(
            &app,
            requested.clone(),
            None,
            Some(true),
            Some(reserve_coins),
        )
        .await?;
        assert_eq!(made.reserved_coins, reserve_coins);
        wait_for_status(&app, &made.offer_id, OfferRecordStatus::Active).await?;

        app.login(Login { fingerprint: bob }).await?;
        take(&app, &made.offer).await?;
        wait_until_confirmed(&app, 9000 + 500 * index).await?;

        app.login(Login { fingerprint: vault }).await?;
        wait_for_status(&app, &made.offer_id, OfferRecordStatus::Completed).await?;
        wait_for_token(&app, &asset_id, 200 * index).await?;
    }

    wait_for_balance(&app, 1900).await
}

/// Somebody can revoke one of these, and can't revoke the other. They have the same asset ID.
#[tokio::test]
async fn test_token_with_other_revocation_terms() -> Result<()> {
    let (mut app, vault, bob) = setup().await?;
    let asset_id = issue(&mut app, bob).await?;
    app.login(Login { fingerprint: vault }).await?;
    allow_normal_offers(&app).await?;
    let requested = OfferAmount {
        asset_id: Some(asset_id.clone()),
        ..xch(200)
    };
    let made = make_for(&app, requested.clone(), None, Some(true), Some(false)).await?;
    app.login(Login { fingerprint: bob }).await?;
    take(&app, &made.offer).await?;
    wait_until_confirmed(&app, 9500).await?;

    app.login(Login { fingerprint: vault }).await?;
    wait_for_token(&app, &asset_id, 200).await?;
    let revocable = OfferAmount {
        hidden_puzzle_hash: Some("07".repeat(32)),
        ..requested
    };
    let error = make_for(&app, revocable, None, Some(true), Some(false))
        .await
        .expect_err("it isn't what the wallet has");
    assert!(error.to_string().contains("revocation terms"), "{error}");

    // The same goes for what an app asks the vault to sign.
    app.login(Login { fingerprint: bob }).await?;
    let sold = app
        .make_offer(MakeOffer {
            require_explicit_terms: false,
            confirmed_handles: Vec::new(),
            requested_assets: vec![xch(100)],
            offered_assets: vec![OfferAmount {
                asset_id: Some(asset_id.clone()),
                ..xch(50)
            }],
            fee: Amount::u64(0),
            receive_address: None,
            expires_at_second: None,
            never_expires: None,
            auto_import: false,
            coin_ids: None,
            pre_split_fee: None,
            pre_split_fee_per_cost: None,
            reserve_coins: None,
        })
        .await?;
    app.login(Login { fingerprint: vault }).await?;
    let wallet = app.sage.read().await.wallet()?;
    let taken = wallet.take_offer(decode_offer(&sold.offer)?, 0).await?;
    let coin_spends: Vec<_> = taken
        .spend_bundle
        .coin_spends
        .iter()
        .chain(&taken.offer.spend_bundle().coin_spends)
        .map(json_spend)
        .collect();
    let request = || SignCoinSpends {
        coin_spends: coin_spends.clone(),
        aggregated_signature: None,
        auto_submit: false,
        partial: true,
    };
    let token = Bytes32::try_from(hex::decode(&asset_id)?.as_slice())?;

    for hidden_puzzle_hash in [Some(Bytes32::new([7; 32])), None] {
        let mut tx = wallet.db.tx().await?;
        tx.update_hidden_puzzle_hash(token, hidden_puzzle_hash)
            .await?;
        tx.commit().await?;
        // Apps have to say what the vault pays for it, so neither of them is signed.
        let error = app
            .sign_coin_spends(request())
            .await
            .expect_err("it's refused");
        assert_eq!(
            error.to_string().contains("revocation terms"),
            hidden_puzzle_hash.is_some(),
            "{error}"
        );
    }

    Ok(())
}

/// What else the vault signs is compared with its offers, so they're always saved.
#[tokio::test]
async fn test_vault_offers_are_always_saved() -> Result<()> {
    let (app, _, _) = setup().await?;
    allow_normal_offers(&app).await?;
    app.make_offer(MakeOffer {
        require_explicit_terms: false,
        confirmed_handles: Vec::new(),
        requested_assets: vec![xch(200)],
        offered_assets: vec![xch(500)],
        fee: Amount::u64(0),
        receive_address: None,
        expires_at_second: None,
        never_expires: None,
        auto_import: false,
        coin_ids: None,
        pre_split_fee: None,
        pre_split_fee_per_cost: None,
        reserve_coins: Some(false),
    })
    .await?;
    let db = app.sage.read().await.wallet()?.db.clone();
    assert_eq!(db.offers(None).await?.len(), 1);
    Ok(())
}

#[tokio::test]
async fn test_partial_vault_offer() -> Result<()> {
    let (mut app, vault, bob) = setup().await?;
    let asset_id = issue(&mut app, bob).await?;

    app.login(Login { fingerprint: vault }).await?;
    let made = app
        .make_partial_offer(MakePartialOffer {
            require_explicit_terms: false,
            offered_asset: xch(400),
            requested_asset: OfferAmount {
                asset_id: Some(asset_id.clone()),
                hidden_puzzle_hash: None,
                amount: Amount::u64(200),
            },
            min_requested_amount: None,
            required_fee: None,
            expires_at_second: Some(unix_time()? + 3600),
            fee: Amount::u64(0),
            fee_per_cost: None,
            coin_ids: None,
        })
        .await?;
    wait_until_confirmed(&app, 2600).await?;
    wait_for_status(&app, &made.offer_id, OfferRecordStatus::Active).await?;

    app.login(Login { fingerprint: bob }).await?;
    app.take_offer(TakeOffer {
        offer: made.offer.clone(),
        amount: Some(Amount::u64(50)),
        fee: Amount::u64(0),
        fee_per_cost: None,
        auto_submit: true,
    })
    .await?;
    wait_until_confirmed(&app, 9100).await?;

    app.login(Login { fingerprint: vault }).await?;
    wait_for_token(&app, &asset_id, 50).await?;
    app.cancel_offer(CancelOffer {
        offer_id: made.offer_id.clone(),
        fee: Amount::u64(0),
        auto_submit: true,
        coin_ids: None,
        fee_per_cost: None,
    })
    .await?;
    wait_for_status(&app, &made.offer_id, OfferRecordStatus::Cancelled).await?;
    wait_until_confirmed(&app, 2900).await?;

    Ok(())
}

/// The offer itself insists on a fee, which the vault pays on top of its own.
#[tokio::test]
async fn test_vault_fills_a_partial_offer_with_a_fee() -> Result<()> {
    let (mut app, vault, bob) = setup().await?;
    let asset_id = issue(&mut app, bob).await?;
    app.login(Login { fingerprint: bob }).await?;
    let made = app
        .make_partial_offer(MakePartialOffer {
            require_explicit_terms: false,
            offered_asset: OfferAmount {
                asset_id: Some(asset_id.clone()),
                hidden_puzzle_hash: None,
                amount: Amount::u64(200),
            },
            requested_asset: xch(400),
            min_requested_amount: None,
            required_fee: Some(Amount::u64(3)),
            expires_at_second: Some(unix_time()? + 3600),
            fee: Amount::u64(0),
            fee_per_cost: None,
            coin_ids: None,
        })
        .await?;
    wait_for_status(&app, &made.offer_id, OfferRecordStatus::Active).await?;

    app.login(Login { fingerprint: vault }).await?;
    wait_until_confirmed(&app, 3000).await?;
    app.take_offer(TakeOffer {
        offer: made.offer,
        amount: Some(Amount::u64(100)),
        fee: Amount::u64(5),
        fee_per_cost: None,
        auto_submit: true,
    })
    .await?;
    wait_for_token(&app, &asset_id, 50).await?;
    wait_until_confirmed(&app, 2892).await
}

/// What the swap pays the vault is guaranteed, even if there's a payment next to it that isn't.
#[tokio::test]
async fn test_summary_of_a_swap_with_a_vault() -> Result<()> {
    let (mut app, vault, bob) = setup().await?;
    let asset_id = issue(&mut app, bob).await?;
    let offer = app
        .make_offer(MakeOffer {
            require_explicit_terms: false,
            confirmed_handles: Vec::new(),
            requested_assets: vec![xch(100)],
            offered_assets: vec![OfferAmount {
                asset_id: Some(asset_id),
                hidden_puzzle_hash: None,
                amount: Amount::u64(300),
            }],
            fee: Amount::u64(0),
            receive_address: None,
            expires_at_second: Some(unix_time()? + 3600),
            never_expires: None,
            auto_import: false,
            coin_ids: None,
            pre_split_fee: None,
            pre_split_fee_per_cost: None,
            reserve_coins: None,
        })
        .await?
        .offer;

    app.login(Login { fingerprint: vault }).await?;
    wait_until_confirmed(&app, 3000).await?;
    let mut coin_spends = app
        .take_offer(TakeOffer {
            offer,
            amount: None,
            fee: Amount::u64(5),
            fee_per_cost: None,
            auto_submit: false,
        })
        .await?
        .spend_bundle
        .coin_spends;

    let view = async |coin_spends| {
        let response = app
            .view_coin_spends(ViewCoinSpends {
                coin_spends,
                for_signing: false,
            })
            .await?;
        assert!(response.summary.unidentified.is_empty());
        anyhow::Ok(response.summary)
    };
    let received = |summary: &TransactionSummary| {
        summary
            .inputs
            .iter()
            .flat_map(|input| &input.outputs)
            .filter(|output| output.receiving)
            .map(|output| output.amount.to_u64())
            .collect::<Vec<_>>()
    };

    let swap = view(coin_spends.clone()).await?;
    assert!(received(&swap).contains(&Some(300)));
    assert!(swap.unguaranteed_payments.is_empty());
    assert_eq!(swap.fee.to_u64(), Some(5));

    let own = {
        let wallet = app.sage.read().await.wallet()?;
        wallet.db.selectable_xch_coins().await?[0].puzzle_hash
    };
    coin_spends.push(json_spend(&token_spend(Bytes32::new([9; 32]), None, own)?));
    let mixed = view(coin_spends).await?;
    assert_eq!(received(&mixed), received(&swap));
    assert_eq!(mixed.fee.to_u64(), swap.fee.to_u64());

    let [payment] = mixed.unguaranteed_payments.as_slice() else {
        panic!("expected one payment that isn't guaranteed");
    };
    assert_eq!(payment.outputs.len(), 1);
    assert_eq!(payment.outputs[0].amount.to_u64(), Some(1000));
    assert!(payment.outputs[0].receiving);

    Ok(())
}

/// Nobody else took the offer yet, so submitting it by itself doesn't do anything. It's still just an
/// offer after that.
#[tokio::test]
async fn test_app_submits_an_open_vault_offer() -> Result<()> {
    let (app, _, _) = setup().await?;
    allow_normal_offers(&app).await?;
    let made = make(&app, Some(unix_time()? + 10_000), None).await?;
    let balance = app
        .get_sync_status(GetSyncStatus {})
        .await?
        .selectable_balance;

    submit_from_app(&app, spent_by_offer(&made.offer)?).await?;

    // That's only what the vault was used for before.
    let kept = app
        .sage
        .read()
        .await
        .wallet()?
        .db
        .vault_transactions()
        .await?;
    assert_eq!(kept.len(), 1);

    app.cancel_offer(CancelOffer {
        offer_id: made.offer_id.clone(),
        fee: Amount::u64(0),
        auto_submit: true,
        coin_ids: None,
        fee_per_cost: None,
    })
    .await?;
    wait_for_status(&app, &made.offer_id, OfferRecordStatus::Cancelled).await?;
    assert_ne!(balance, Amount::u64(2900));
    wait_for_balance(&app, 2900).await?;

    Ok(())
}

/// A vault that takes an offer can hand over the signed transaction without submitting it. What it
/// pays with isn't used for anything else.
#[tokio::test]
async fn test_unsubmitted_taking_holds_its_coins() -> Result<()> {
    let (app, vault, bob) = setup().await?;
    app.login(Login { fingerprint: bob }).await?;
    wait_until_confirmed(&app, 10_000).await?;
    let made = app
        .make_offer(MakeOffer {
            require_explicit_terms: false,
            confirmed_handles: Vec::new(),
            requested_assets: vec![xch(500)],
            offered_assets: vec![xch(200)],
            fee: Amount::u64(0),
            receive_address: None,
            expires_at_second: Some(unix_time()? + 10_000),
            never_expires: None,
            auto_import: true,
            coin_ids: None,
            pre_split_fee: None,
            pre_split_fee_per_cost: None,
            reserve_coins: None,
        })
        .await?;

    app.login(Login { fingerprint: vault }).await?;
    wait_until_confirmed(&app, 3000).await?;
    app.take_offer(TakeOffer {
        offer: made.offer,
        fee: Amount::u64(0),
        auto_submit: false,
        fee_per_cost: None,
        amount: None,
    })
    .await?;

    let status = app.get_sync_status(GetSyncStatus {}).await?;
    assert_ne!(status.selectable_balance, Amount::u64(3000));

    Ok(())
}

/// An app that has an offer which was deleted can't keep the vault from using its coins, no matter
/// how long the offer lasts.
#[tokio::test]
async fn test_deleted_offer_cant_hold_its_coins() -> Result<()> {
    let (app, _, _) = setup().await?;
    allow_normal_offers(&app).await?;

    let made = make(&app, Some(unix_time()? + 365 * 24 * 60 * 60), None).await?;
    app.delete_offer(DeleteOffer {
        offer_id: made.offer_id,
    })
    .await?;
    let status = app.get_sync_status(GetSyncStatus {}).await?;
    assert_eq!(status.selectable_balance, Amount::u64(2900));

    submit_from_app(&app, spent_by_offer(&made.offer)?).await?;
    let status = app.get_sync_status(GetSyncStatus {}).await?;
    assert_eq!(status.selectable_balance, Amount::u64(2900));

    Ok(())
}
