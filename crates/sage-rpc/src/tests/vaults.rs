use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Result, bail};
use chia_wallet_sdk::{
    chia::puzzle_types::{
        Memos, Proof,
        cat::GenesisByCoinIdTailArgs,
        offer::{NotarizedPayment, Payment, SettlementPaymentsSolution},
    },
    clvm_traits::{clvm_list, clvm_quote},
    clvm_utils::ToTreeHash,
    clvmr::NodePtr,
    driver::{
        CatInfo, CatSpend, ClawbackV2, OptionContract, OptionInfo, P2Singleton, Vault, VaultInfo,
    },
    prelude::*,
    puzzles::SETTLEMENT_PAYMENT_HASH,
    test::{BlsPair, sign_transaction},
    types::{payment_assertion, tree_hash_notarized_payment},
    utils::Address,
};
use sage_api::{
    AddVaultKey, AssetKind, Combine, FindVaults, FoundVault, GetKeys, GetVault,
    GetVaultRecoveryKit, GetWalletAddress, ImportVault, OutputPurpose, SetChangeAddress,
    SetNetworkOverride, TransactionInput, VaultKeyKind, VaultKeyRole, VaultState, ViewCoinSpends,
    WalletKind,
};
use sage_database::{VaultConfig, VaultLayout};
use sage_wallet::{
    SyncEvent, VAULT_MESSAGE_MODE, VaultMarker, build_vault, spend_custody_side, vault_hashes,
    vault_p2_puzzle_hash,
};

use super::{vault_keys::new_custody_key, *};

pub const WAIT: u64 = 43200;

pub fn mnemonic(seed: u8) -> Mnemonic {
    Mnemonic::from_entropy(&[seed; 32]).expect("valid entropy")
}

pub fn secret_key(seed: u8) -> SecretKey {
    SecretKey::from_seed(&mnemonic(seed).to_seed(""))
}

pub fn vault_id(launcher_id: Bytes32) -> String {
    Address::new(launcher_id, "vault".to_string())
        .encode()
        .expect("valid address")
}

/// Creates a vault that Sage knows nothing about, and a marker for each of the recovery keys.
pub async fn create_vault(
    app: &TestApp,
    config: &VaultConfig,
    recovery_keys: &[&SecretKey],
) -> Result<Bytes32> {
    let payer = BlsPair::new(99);
    let mut sim = app.sim.lock().await;
    let coin = sim.new_coin(StandardLayer::new(payer.pk).tree_hash().into(), 1);

    let mut ctx = SpendContext::new();
    let built = build_vault(&mut ctx, config)?;
    let (mut conditions, vault) = Launcher::new(coin.coin_id(), 1).mint_vault(
        &mut ctx,
        built.hashes.inner_puzzle_hash,
        built.memos,
    )?;

    for recovery_key in recovery_keys {
        let marker = VaultMarker::sign(
            recovery_key,
            TESTNET11_CONSTANTS.genesis_challenge,
            vault.info.launcher_id,
        );
        conditions = conditions.with(marker.create_coin(&mut ctx)?);
    }

    StandardLayer::new(payer.pk).spend(&mut ctx, coin, conditions)?;

    let coin_spends = ctx.take();
    let signature = sign_transaction(&coin_spends, &[payer.sk])?;
    sim.new_transaction(SpendBundle::new(coin_spends, signature))?;

    Ok(vault.info.launcher_id)
}

/// An app that has connected to the simulator, even though no wallet is open.
pub async fn connected_app() -> Result<TestApp> {
    let app = TestApp::new().await?;

    timeout(Duration::from_secs(10), async {
        while app.get_peers(GetPeers {}).await?.peers.is_empty() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        Ok(app)
    })
    .await?
}

async fn find(app: &TestApp, query: impl Into<String>) -> Result<Vec<FoundVault>> {
    let response = app
        .find_vaults(FindVaults {
            query: query.into(),
            time_limit: None,
        })
        .await?;
    assert!(response.is_complete);
    Ok(response.vaults)
}

pub fn import(vault_id: String, key: Option<Mnemonic>) -> ImportVault {
    ImportVault {
        name: "Vault".to_string(),
        vault_id,
        recovery_kit: None,
        key: key.map(|key| key.to_string()),
        login: true,
        emoji: None,
    }
}

pub fn unix_time() -> Result<u64> {
    Ok(SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs())
}

pub fn expect_error<T>(result: Result<T>, message: &str) -> Result<()> {
    match result {
        Ok(_) => bail!("expected an error with \"{message}\""),
        Err(error) if error.to_string().contains(message) => Ok(()),
        Err(error) => bail!("expected an error with \"{message}\", got: {error}"),
    }
}

#[tokio::test]
async fn test_recovery_words_find_their_vaults() -> Result<()> {
    let app = connected_app().await?;
    let recovery = secret_key(2);
    let config = |custody| {
        VaultConfig::new(
            secret_key(custody).public_key(),
            recovery.public_key(),
            WAIT,
        )
    };

    assert_eq!(find(&app, mnemonic(2).to_string()).await?, []);

    let first = create_vault(&app, &config(1), &[&recovery]).await?;
    let second = create_vault(&app, &config(3), &[&recovery]).await?;

    // Its marker says that these words recover it, but its layout doesn't.
    let other = VaultConfig::new(secret_key(1).public_key(), secret_key(4).public_key(), WAIT);
    create_vault(&app, &other, &[&recovery]).await?;

    app.sim
        .lock()
        .await
        .new_coin(vault_p2_puzzle_hash(first, 3), 500);

    // Typing the words in another way doesn't matter.
    let vaults = find(&app, format!("  {}\n", mnemonic(2))).await?;
    assert_eq!(vaults.len(), 2);

    assert_eq!(vaults[0].vault_id, vault_id(first));
    assert_eq!(vaults[0].launcher_id, hex::encode(first));
    assert_eq!(vaults[0].state, VaultState::Active);
    assert_eq!(vaults[0].balance.to_u64(), Some(500));
    assert_eq!(vaults[0].key_role, Some(VaultKeyRole::Recovery));
    assert_eq!(vaults[0].fingerprint, None);

    let setup = vaults[0].setup.as_ref().expect("setup");
    assert_eq!(setup.recovery_wait, WAIT);
    assert_eq!(setup.custody.threshold, 1);
    assert_eq!(setup.custody.keys[0].kind, VaultKeyKind::Bls);
    assert!(setup.custody.keys[0].is_puzzle_signed);
    assert!(!setup.custody.can_sign);

    assert_eq!(vaults[1].vault_id, vault_id(second));
    assert_eq!(vaults[1].balance.to_u64(), Some(0));

    // Searching doesn't save the words.
    assert!(app.get_keys(GetKeys {}).await?.keys.is_empty());

    // The custody key's words aren't what finds a vault.
    assert_eq!(find(&app, mnemonic(1).to_string()).await?, []);

    let search = FindVaults {
        query: mnemonic(2).to_string(),
        time_limit: Some(0),
    };
    expect_error(app.find_vaults(search).await, "Timeout")?;

    Ok(())
}

#[tokio::test]
async fn test_find_vault_by_id_address_and_kit() -> Result<()> {
    let mut app = connected_app().await?;
    let config = VaultConfig::new(secret_key(1).public_key(), secret_key(2).public_key(), WAIT);
    let launcher_id = create_vault(&app, &config, &[]).await?;

    for query in [
        vault_id(launcher_id),
        hex::encode(launcher_id),
        format!("0x{launcher_id}"),
        sage_wallet::write_vault_kit(launcher_id, &config)?,
    ] {
        let vaults = find(&app, query).await?;
        assert_eq!(vaults.len(), 1);
        assert_eq!(vaults[0].vault_id, vault_id(launcher_id));
        assert_eq!(vaults[0].key_role, None);
        assert!(vaults[0].setup.is_some());
    }

    let address = |puzzle_hash| Address::new(puzzle_hash, "txch".to_string()).encode();
    expect_error(
        find(&app, address(vault_p2_puzzle_hash(launcher_id, 0))?).await,
        "Nothing has been spent from this address",
    )?;
    expect_error(
        find(&app, vault_id(Bytes32::new([1; 32]))).await,
        "There's no vault",
    )?;
    expect_error(find(&app, "nonsense").await, "Invalid vault ID")?;
    expect_error(find(&app, "{}").await, "isn't a recovery kit")?;

    // Once it's a wallet, it can be opened instead.
    let fingerprint = app
        .import_vault(import(vault_id(launcher_id), None))
        .await?
        .fingerprint;
    app.consume_until(|event| matches!(event, SyncEvent::Subscribed))
        .await;
    let vaults = find(&app, vault_id(launcher_id)).await?;
    assert_eq!(vaults[0].fingerprint, Some(fingerprint));
    expect_error(
        app.import_vault(import(vault_id(launcher_id), None)).await,
        "already exists",
    )?;

    Ok(())
}

#[tokio::test]
async fn test_import_vault_and_add_its_keys() -> Result<()> {
    let mut app = connected_app().await?;
    let config = VaultConfig::new(secret_key(1).public_key(), secret_key(2).public_key(), WAIT);
    let launcher_id = create_vault(&app, &config, &[]).await?;

    // A key that isn't the vault's is refused before anything is saved.
    expect_error(
        app.import_vault(import(vault_id(launcher_id), Some(mnemonic(3))))
            .await,
        "isn't one of the vault's keys",
    )?;
    assert!(app.get_keys(GetKeys {}).await?.keys.is_empty());

    let fingerprint = app
        .import_vault(import(hex::encode(launcher_id), None))
        .await?
        .fingerprint;
    app.consume_until(|event| matches!(event, SyncEvent::Subscribed))
        .await;

    let wallet = app
        .get_wallet(GetWallet { fingerprint: None })
        .await?
        .wallet
        .expect("the vault should be open");
    assert_eq!(wallet.fingerprint, fingerprint);
    assert_eq!(
        wallet.kind,
        WalletKind::Vault {
            vault_id: vault_id(launcher_id),
            launcher_id: hex::encode(launcher_id),
            keys: Vec::new()
        }
    );

    let vault = app.get_vault(GetVault {}).await?.vault;
    assert_eq!(vault.state, VaultState::Active);
    assert_eq!(vault.recovery, None);
    let setup = vault.setup.expect("setup");
    assert!(!setup.custody.can_sign);
    assert!(!setup.recovery.can_sign);

    // Its keys can be added one by one, but nothing else can.
    expect_error(
        app.add_vault_key(AddVaultKey {
            key: mnemonic(3).to_string(),
        })
        .await,
        "isn't one of the vault's keys",
    )?;
    expect_error(
        app.add_vault_key(AddVaultKey {
            key: hex::encode(secret_key(1).public_key().to_bytes()),
        })
        .await,
        "words or secret key are needed",
    )?;

    for (seed, role) in [(1, VaultKeyRole::Custody), (2, VaultKeyRole::Recovery)] {
        let added = app
            .add_vault_key(AddVaultKey {
                key: mnemonic(seed).to_string(),
            })
            .await?;
        assert_eq!(added.role, role);
        assert_eq!(
            added.fingerprint,
            secret_key(seed).public_key().get_fingerprint()
        );
    }

    let setup = app
        .get_vault(GetVault {})
        .await?
        .vault
        .setup
        .expect("setup");
    assert!(setup.custody.can_sign);
    assert!(setup.recovery.can_sign);

    // The address is the same whichever keys Sage has.
    assert_eq!(
        app.get_wallet_address(GetWalletAddress {
            fingerprint,
            network_id: "testnet11".to_string(),
        })
        .await?
        .address,
        Address::new(vault_p2_puzzle_hash(launcher_id, 0), "txch".to_string()).encode()?
    );

    // The recovery kit leads back to the same vault.
    let kit = app
        .get_vault_recovery_kit(GetVaultRecoveryKit {})
        .await?
        .recovery_kit;
    assert_eq!(find(&app, kit).await?[0].setup, Some(setup));

    Ok(())
}

#[tokio::test]
async fn test_import_uses_keys_that_sage_has() -> Result<()> {
    let mut app = connected_app().await?;

    // The custody key is derived from a wallet, and the recovery key has been typed in.
    let fingerprint = app
        .import_wallet(ImportWallet {
            name: "Alice".to_string(),
            key: mnemonic(1).to_string(),
            derivation_index: 0,
            hardened: None,
            unhardened: None,
            save_secrets: true,
            login: true,
            emoji: None,
        })
        .await?
        .fingerprint;

    let custody = [12381, 8444, 12, 4]
        .into_iter()
        .fold(secret_key(1), |key, index| key.derive_hardened(index));
    let config = VaultConfig::new(custody.public_key(), secret_key(2).public_key(), WAIT);
    let launcher_id = create_vault(&app, &config, &[]).await?;

    app.import_vault(import(vault_id(launcher_id), Some(mnemonic(2))))
        .await?;
    app.consume_until(|event| matches!(event, SyncEvent::Subscribed))
        .await;

    let setup = app
        .get_vault(GetVault {})
        .await?
        .vault
        .setup
        .expect("setup");
    assert_eq!(setup.custody.keys[0].fingerprint, Some(fingerprint));
    assert!(setup.custody.can_sign);
    assert!(setup.recovery.can_sign);

    Ok(())
}

/// The words of a wallet stand for the custody key that's derived from them, whether they're
/// entered along with the vault or later.
#[tokio::test]
async fn test_enter_the_words_that_a_custody_key_is_derived_from() -> Result<()> {
    let custody = [12381, 8444, 12, 4]
        .into_iter()
        .fold(secret_key(1), |key, index| key.derive_hardened(index));
    let config = VaultConfig::new(custody.public_key(), secret_key(2).public_key(), WAIT);

    for is_imported_with_words in [true, false] {
        let app = connected_app().await?;
        let launcher_id = create_vault(&app, &config, &[]).await?;
        let words = is_imported_with_words.then(|| mnemonic(1));
        app.import_vault(import(vault_id(launcher_id), words))
            .await?;

        if !is_imported_with_words {
            let added = app
                .add_vault_key(AddVaultKey {
                    key: mnemonic(1).to_string(),
                })
                .await?;
            assert_eq!(added.role, VaultKeyRole::Custody);
        }

        let fingerprint = secret_key(1).public_key().get_fingerprint();
        let setup = app.get_vault(GetVault {}).await?.vault.setup;
        let custody = setup.expect("setup").custody;
        assert_eq!(custody.keys[0].fingerprint, Some(fingerprint));
        assert!(custody.can_sign);

        // What it signs is checked before it's submitted.
        app.change_vault_keys(new_custody_key()).await?;
    }

    Ok(())
}

#[tokio::test]
async fn test_vault_endpoints_need_a_vault() -> Result<()> {
    let mut app = connected_app().await?;
    app.setup_bls(0).await?;

    expect_error(app.get_vault(GetVault {}).await, "isn't a vault")?;
    expect_error(
        app.get_vault_recovery_kit(GetVaultRecoveryKit {}).await,
        "isn't a vault",
    )?;
    expect_error(
        app.add_vault_key(AddVaultKey {
            key: mnemonic(1).to_string(),
        })
        .await,
        "isn't a vault",
    )?;

    Ok(())
}

/// What an endpoint does is decided by one table, before anything else happens.
#[tokio::test]
async fn test_view_only_vault_refuses_to_sign() -> Result<()> {
    let mut app = connected_app().await?;
    let config = VaultConfig::new(secret_key(1).public_key(), secret_key(2).public_key(), WAIT);
    let launcher_id = create_vault(&app, &config, &[]).await?;

    // The recovery key can't spend from the vault either.
    let fingerprint = app
        .import_vault(import(vault_id(launcher_id), Some(mnemonic(2))))
        .await?
        .fingerprint;
    app.consume_until(|event| matches!(event, SyncEvent::Subscribed))
        .await;

    let refusal = "doesn't have the keys to sign for this vault";
    let address =
        Address::new(vault_p2_puzzle_hash(launcher_id, 0), "txch".to_string()).encode()?;

    expect_error(
        app.send_xch(SendXch {
            address: address.clone(),
            amount: Amount::u64(1),
            fee: Amount::u64(0),
            fee_per_cost: None,
            deduct_fee: false,
            coin_ids: None,
            memos: Vec::new(),
            clawback: None,
            confirmed_handles: Vec::new(),
            auto_submit: false,
        })
        .await,
        refusal,
    )?;
    expect_error(
        app.sign_coin_spends(SignCoinSpends {
            coin_spends: Vec::new(),
            aggregated_signature: None,
            auto_submit: false,
            partial: false,
        })
        .await,
        refusal,
    )?;

    // Change always returns to the vault.
    expect_error(
        app.set_change_address(SetChangeAddress {
            fingerprint,
            change_address: Some(address),
        })
        .await,
        "always returns to the vault",
    )?;
    app.set_change_address(SetChangeAddress {
        fingerprint,
        change_address: None,
    })
    .await?;

    // Another network could have a different vault with the same ID, or none at all.
    expect_error(
        app.set_network_override(SetNetworkOverride {
            fingerprint,
            name: Some("mainnet".to_string()),
        })
        .await,
        "only exists on the network that it was created on",
    )?;

    Ok(())
}

/// A vault that's open, along with what it takes to ask it for something that Sage didn't make.
struct OpenVault {
    vault: Vault,
    config: VaultConfig,
    custody_hash: Bytes32,
}

/// A coin that the vault lets do this.
#[derive(Clone, Copy)]
struct Approval {
    coin_id: Bytes32,
    delegated_puzzle_hash: Bytes32,
}

impl OpenVault {
    async fn new(app: &mut TestApp) -> Result<Self> {
        let config = VaultConfig::new(secret_key(1).public_key(), secret_key(2).public_key(), WAIT);
        let launcher_id = create_vault(app, &config, &[]).await?;

        app.import_vault(import(vault_id(launcher_id), Some(mnemonic(1))))
            .await?;
        app.consume_until(|event| matches!(event, SyncEvent::Subscribed))
            .await;

        let sage = app.sage.read().await;
        let history = sage.wallet()?.db.vault_history(launcher_id).await?;
        let current = *history.current().expect("the vault should be synced");
        let custody_hash = current.inner_puzzle_hash.expect("known puzzle");
        let vault = Vault::new(
            current.coin,
            history.current_proof().expect("known parent"),
            VaultInfo::new(launcher_id, custody_hash.into()),
        );

        Ok(Self {
            vault,
            config,
            custody_hash,
        })
    }

    fn p2(&self) -> P2Singleton {
        P2Singleton::new(self.vault.info.launcher_id, 0)
    }

    fn address(&self) -> Bytes32 {
        self.p2().tree_hash().into()
    }

    /// Spends one of its coins, and recreates the vault with the puzzle hash.
    fn spend(
        &self,
        coin: Coin,
        conditions: Conditions,
        target: Bytes32,
        expires_at: Option<u64>,
    ) -> Result<Vec<CoinSpend>> {
        let mut ctx = SpendContext::new();
        let (spend, approval) = self.p2_spend(&mut ctx, coin.coin_id(), conditions)?;
        ctx.spend(coin, spend)?;
        self.approve(&mut ctx, &[approval], target, expires_at)?;
        Ok(ctx.take())
    }

    /// Spends the puzzle of the vault's address, along with the message that approves it.
    fn p2_spend(
        &self,
        ctx: &mut SpendContext,
        coin_id: Bytes32,
        conditions: Conditions,
    ) -> Result<(Spend, Approval)> {
        let delegated = ctx.delegated_spend(conditions)?;
        let spend = self.p2().spend(ctx, self.custody_hash, 1, delegated)?;
        let approval = Approval {
            coin_id,
            delegated_puzzle_hash: ctx.tree_hash(delegated.puzzle).into(),
        };
        Ok((spend, approval))
    }

    /// Recreates the vault with the puzzle hash, and approves what the coins do.
    fn approve(
        &self,
        ctx: &mut SpendContext,
        approvals: &[Approval],
        target: Bytes32,
        expires_at: Option<u64>,
    ) -> Result<()> {
        let mut conditions = Conditions::new().create_coin(target, 1, Memos::None);
        for approval in approvals {
            conditions = conditions.send_message(
                VAULT_MESSAGE_MODE,
                approval.delegated_puzzle_hash.to_vec().into(),
                vec![ctx.alloc(&approval.coin_id)?],
            );
        }
        if let Some(expires_at) = expires_at {
            conditions = conditions.assert_before_seconds_absolute(expires_at);
        }

        let delegated = ctx.delegated_spend(conditions)?;
        let spend = spend_custody_side(
            ctx,
            &VaultLayout::Active(self.config.clone()),
            delegated,
            &[secret_key(1).public_key()],
        )?;
        self.vault.spend(ctx, &spend)?;
        Ok(())
    }
}

/// Whatever comes in through the API is checked before it's signed for a vault.
#[tokio::test]
async fn test_sign_coin_spends_for_a_vault() -> Result<()> {
    let mut app = connected_app().await?;
    let vault = OpenVault::new(&mut app).await?;
    let custody_hash = vault.custody_hash;
    let coins = {
        let mut sim = app.sim.lock().await;
        [(); 2].map(|()| sim.new_coin(vault.address(), 1000))
    };

    let spend = |coin: Coin,
                 conditions: Conditions,
                 target: Bytes32,
                 expires_at: Option<u64>|
     -> Result<SignCoinSpends> {
        let coin_spends = vault.spend(coin, conditions.reserve_fee(1000), target, expires_at)?;
        Ok(SignCoinSpends {
            coin_spends: coin_spends.iter().map(json_spend).collect(),
            aggregated_signature: None,
            auto_submit: true,
            partial: false,
        })
    };
    let request = |target, expires_at| spend(coins[0], Conditions::new(), target, expires_at);

    let view = |request: SignCoinSpends, for_signing: bool| ViewCoinSpends {
        coin_spends: request.coin_spends,
        for_signing,
    };

    let soon = unix_time()? + 1000;
    let other = VaultConfig::new(secret_key(3).public_key(), secret_key(2).public_key(), WAIT);
    let other_hash = vault_hashes(&other)?.inner_puzzle_hash.into();
    expect_error(
        app.sign_coin_spends(request(other_hash, Some(soon))?).await,
        "it would change the vault's keys",
    )?;
    expect_error(
        app.sign_coin_spends(request(custody_hash, None)?).await,
        "it doesn't expire",
    )?;
    expect_error(
        app.sign_coin_spends(request(custody_hash, Some(4_000_000_000))?)
            .await,
        "it can be used for too long",
    )?;

    // It's refused before the user is asked, but can still be looked at.
    expect_error(
        app.view_coin_spends(view(request(other_hash, Some(soon))?, true))
            .await,
        "it would change the vault's keys",
    )?;
    app.view_coin_spends(view(request(other_hash, Some(soon))?, false))
        .await?;
    app.view_coin_spends(view(request(custody_hash, Some(soon))?, true))
        .await?;

    // Both could be in the same block, where the payment that they insist on only happens once.
    let insisting = |coin| -> Result<SignCoinSpends> {
        let payment = Conditions::new().assert_puzzle_announcement(Bytes32::new([7; 32]));
        Ok(SignCoinSpends {
            auto_submit: false,
            ..spend(coin, payment, custody_hash, Some(soon))?
        })
    };
    app.sign_coin_spends(insisting(coins[1])?).await?;
    expect_error(
        app.sign_coin_spends(insisting(coins[0])?).await,
        "already counts on the same payment",
    )?;

    app.sign_coin_spends(request(custody_hash, Some(soon))?)
        .await?;

    Ok(())
}

/// Views a request that only has what Sage can identify.
async fn view_for_signing(
    app: &TestApp,
    coin_spends: &[CoinSpend],
) -> Result<Vec<TransactionInput>> {
    let summary = app
        .view_coin_spends(ViewCoinSpends {
            coin_spends: coin_spends.iter().map(json_spend).collect(),
            for_signing: true,
        })
        .await?
        .summary;
    assert!(summary.unidentified.is_empty());
    Ok(summary.inputs)
}

/// A coin that the vault approves can have anything around the puzzle of its address.
#[tokio::test]
async fn test_requests_with_unidentified_coins() -> Result<()> {
    let mut app = connected_app().await?;
    let vault = OpenVault::new(&mut app).await?;
    let mut ctx = SpendContext::new();
    let sent = |amount| Conditions::new().create_coin(Bytes32::new([8; 32]), amount, Memos::None);
    let soon = Some(unix_time()? + 1000);

    let coin = app.sim.lock().await.new_coin(vault.address(), 1000);
    let (spend, approved_xch) = vault.p2_spend(&mut ctx, coin.coin_id(), sent(1000))?;
    ctx.spend(coin, spend)?;

    let info = CatInfo::new(Bytes32::new([6; 32]), None, vault.address());
    let issued = Coin::new(Bytes32::new([5; 32]), info.puzzle_hash().into(), 1000);
    let cat = Cat::new(issued, None, info).child(vault.address(), 1000);
    let (spend, approved_cat) = vault.p2_spend(&mut ctx, cat.coin.coin_id(), sent(1000))?;
    Cat::spend_all(&mut ctx, &[CatSpend::new(cat, spend)])?;

    // Somebody else can create a clawback for the vault, which it hasn't saved yet.
    let clawback = ClawbackV2::new(vault.address(), Bytes32::new([8; 32]), 1 << 40, 1000, false);
    let clawback_hash = clawback.tree_hash().into();
    let memos = ctx.memos(&(Bytes32::new([8; 32]), (clawback.memo(), ())))?;
    let created = ctx.delegated_spend(sent(0).create_coin(clawback_hash, 1000, memos))?;
    let parent = Coin::new(
        Bytes32::new([3; 32]),
        ctx.tree_hash(created.puzzle).into(),
        1000,
    );
    ctx.spend(parent, created)?;
    let returned = Coin::new(parent.coin_id(), clawback_hash, 1000);
    let (spend, approved_clawback) = vault.p2_spend(&mut ctx, returned.coin_id(), sent(1000))?;
    let spend = clawback.sender_spend(&mut ctx, spend)?;
    ctx.spend(returned, spend)?;
    let known = ctx.take();
    let approved_known = [approved_xch, approved_cat, approved_clawback];

    // This only runs the puzzle that it's given in the solution, but any layer would do.
    let wrapper = ctx.alloc(&clvm_list!(2, 2, 3))?;
    let wrapper_hash = ctx.tree_hash(wrapper).into();
    let unknown = Coin::new(Bytes32::new([4; 32]), wrapper_hash, 3);
    let (inner, approved_unknown) = vault.p2_spend(&mut ctx, unknown.coin_id(), sent(3))?;
    let solution = ctx.alloc(&(inner.puzzle, inner.solution))?;
    ctx.spend(unknown, Spend::new(wrapper, solution))?;
    let unknown_spends = ctx.take();

    // This one comes from the vault's own XCH, so there's nothing else in it.
    let parent = Coin::new(Bytes32::new([5; 32]), vault.address(), 3);
    let created = Conditions::new().create_coin(wrapper_hash, 3, Memos::None);
    let (spend, approved_parent) = vault.p2_spend(&mut ctx, parent.coin_id(), created)?;
    ctx.spend(parent, spend)?;
    let own = Coin::new(parent.coin_id(), wrapper_hash, 3);
    let (inner, approved_own) = vault.p2_spend(&mut ctx, own.coin_id(), sent(3))?;
    let solution = ctx.alloc(&(inner.puzzle, inner.solution))?;
    ctx.spend(own, Spend::new(wrapper, solution))?;
    let own_spends = ctx.take();

    // The vault gives up an option for something that isn't known, and that it might not even get.
    let paid = Conditions::new().create_coin(vault.address(), 5, Memos::None);
    let paid = ctx.delegated_spend(paid)?;
    let held_hash = ctx.tree_hash(paid.puzzle).into();
    let held = Coin::new(Bytes32::new([4; 32]), held_hash, 5);
    ctx.spend(held, paid)?;
    let info = OptionInfo::new(
        Bytes32::new([7; 32]),
        held.coin_id(),
        Bytes32::new([7; 32]),
        vault.address(),
    );
    let option = OptionContract::new(
        Coin::new(Bytes32::new([7; 32]), info.puzzle_hash().into(), 1),
        Proof::Lineage(LineageProof {
            parent_parent_coin_info: Bytes32::new([7; 32]),
            parent_inner_puzzle_hash: Bytes32::new([7; 32]),
            parent_amount: 1,
        }),
        info,
    );
    let held_coin_id = ctx.alloc(&held.coin_id())?;
    let exercised = Conditions::new()
        .send_message(
            23,
            info.underlying_delegated_puzzle_hash.into(),
            vec![held_coin_id],
        )
        .melt_singleton(None);
    let (spend, approved_option) = vault.p2_spend(&mut ctx, option.coin.coin_id(), exercised)?;
    option.spend(&mut ctx, spend)?;
    let option_spends = ctx.take();

    for (coin_spends, approvals, unidentified) in [
        (known.clone(), approved_known.to_vec(), vec![]),
        (
            unknown_spends.clone(),
            vec![approved_unknown],
            vec![unknown],
        ),
        (
            [known.clone(), unknown_spends.clone()].concat(),
            [&approved_known[..], &[approved_unknown]].concat(),
            vec![unknown],
        ),
        // The vault has nothing to do with the coin here.
        (
            [known, unknown_spends].concat(),
            approved_known.to_vec(),
            vec![],
        ),
        (own_spends, vec![approved_parent, approved_own], vec![]),
        (option_spends, vec![approved_option], vec![held]),
    ] {
        vault.approve(&mut ctx, &approvals, vault.custody_hash, soon)?;
        let summary = app
            .view_coin_spends(ViewCoinSpends {
                coin_spends: coin_spends
                    .iter()
                    .chain(&ctx.take())
                    .map(json_spend)
                    .collect(),
                for_signing: false,
            })
            .await?
            .summary;
        let found: Vec<_> = summary
            .unidentified
            .iter()
            .map(|coin| (coin.coin_id.clone(), coin.amount.to_u64()))
            .collect();
        let expected: Vec<_> = unidentified
            .iter()
            .map(|coin| (hex::encode(coin.coin_id()), Some(coin.amount)))
            .collect();
        assert_eq!(found, expected);

        // What the option holds isn't certain to go to the vault, so it could lose the option.
        if unidentified == [held] {
            let lost: Vec<_> = summary
                .unaccounted
                .iter()
                .map(|lost| {
                    (
                        lost.asset.as_ref().map(|asset| asset.kind),
                        lost.amount.to_u64(),
                    )
                })
                .collect();
            assert_eq!(lost, [(Some(AssetKind::Option), Some(1))]);
        }
    }

    Ok(())
}

/// Nobody is named who might not get what the vault pays.
#[tokio::test]
async fn test_requests_show_where_the_money_goes() -> Result<()> {
    let mut app = connected_app().await?;
    let vault = OpenVault::new(&mut app).await?;
    let settlement: Bytes32 = SETTLEMENT_PAYMENT_HASH.into();
    let merchant = Bytes32::new([8; 32]);
    let (coin, incoming) = {
        let mut sim = app.sim.lock().await;
        (
            sim.new_coin(vault.address(), 1000),
            sim.new_coin(settlement, 3000),
        )
    };
    let soon = Some(unix_time()? + 1000);
    let address = |puzzle_hash| Address::new(puzzle_hash, "txch".to_string()).encode();

    // The vault only insists on what it gets, so whoever submits this decides who it pays.
    let mut ctx = SpendContext::new();
    let price = NotarizedPayment::new(
        Bytes32::new([1; 32]),
        vec![Payment::new(vault.address(), 3000, Memos::None)],
    );
    let assertion = payment_assertion(settlement, tree_hash_notarized_payment(&ctx, &price));
    let mut coin_spends = vault.spend(
        coin,
        Conditions::new()
            .create_coin(settlement, 1000, Memos::None)
            .with(assertion),
        vault.custody_hash,
        soon,
    )?;
    for (coin, payment) in [
        (incoming, price),
        (
            Coin::new(coin.coin_id(), settlement, 1000),
            NotarizedPayment::new(
                Bytes32::new([2; 32]),
                vec![Payment::new(merchant, 1000, Memos::None)],
            ),
        ),
    ] {
        coin_spends.push(SettlementLayer.construct_coin_spend(
            &mut ctx,
            coin,
            SettlementPaymentsSolution::new(vec![payment]),
        )?);
    }

    let outputs: Vec<_> = view_for_signing(&app, &coin_spends)
        .await?
        .into_iter()
        .flat_map(|input| input.outputs)
        .map(|output| (output.address, output.receiving, output.purpose))
        .collect();
    assert!(outputs.contains(&(address(settlement)?, false, Some(OutputPurpose::Trade))));
    assert!(
        !outputs
            .iter()
            .any(|(to, ..)| Some(to) == address(merchant).ok().as_ref())
    );
    assert!(outputs.contains(&(address(vault.address())?, true, None)));

    Ok(())
}

/// What a vault pays is listed no matter which coins it goes through.
#[tokio::test]
async fn test_requests_show_coins_in_between() -> Result<()> {
    let mut app = connected_app().await?;
    let vault = OpenVault::new(&mut app).await?;
    let [merchant, stranger] = [[8; 32], [9; 32]].map(Bytes32::new);
    let coin = app.sim.lock().await.new_coin(vault.address(), 1000);

    let mut ctx = SpendContext::new();
    let puzzle = ctx.alloc(&clvm_quote!(Conditions::new().create_coin(
        stranger,
        900,
        Memos::None
    )))?;
    let puzzle_hash: Bytes32 = ctx.tree_hash(puzzle).into();
    let between = Coin::new(coin.coin_id(), puzzle_hash, 900);
    let mut coin_spends = vault.spend(
        coin,
        Conditions::new()
            .create_coin(merchant, 100, Memos::None)
            .create_coin(puzzle_hash, 900, Memos::None),
        vault.custody_hash,
        Some(unix_time()? + 1000),
    )?;
    ctx.spend(between, Spend::new(puzzle, NodePtr::NIL))?;
    coin_spends.extend(ctx.take());

    let inputs = view_for_signing(&app, &coin_spends).await?;
    let input = inputs
        .iter()
        .find(|input| input.coin_id == hex::encode(between.coin_id()))
        .expect("the coin in between");
    assert!(
        input
            .asset
            .as_ref()
            .is_some_and(|asset| asset.asset_id.is_none())
    );
    assert_eq!(
        input.outputs[0].address,
        Address::new(stranger, "txch".to_string()).encode()?
    );
    assert_eq!(input.outputs[0].purpose, None);
    Ok(())
}

/// Whoever adds revocation terms to a token can take it back, and the vault has none of it that
/// would tell it apart.
#[tokio::test]
async fn test_requests_cant_bring_in_a_revocable_token() -> Result<()> {
    let mut app = connected_app().await?;
    let vault = OpenVault::new(&mut app).await?;
    let coin = app.sim.lock().await.new_coin(vault.address(), 1000);
    let mut ctx = SpendContext::new();
    let tail = ctx.curry(GenesisByCoinIdTailArgs::new(coin.coin_id()))?;
    let hint = ctx.hint(vault.address())?;
    let puzzle = ctx.alloc(&clvm_quote!(
        Conditions::new()
            .create_coin(vault.address(), 1000, hint)
            .run_cat_tail(None, tail, NodePtr::NIL)
    ))?;
    let puzzle_hash: Bytes32 = ctx.tree_hash(puzzle).into();

    for (hidden_puzzle_hash, is_allowed) in [
        (Some(Bytes32::new([9; 32])), false),
        (Some(vault.address()), true),
        (None, true),
    ] {
        let info = CatInfo::new(ctx.tree_hash(tail).into(), hidden_puzzle_hash, puzzle_hash);
        let eve = Coin::new(coin.coin_id(), info.puzzle_hash().into(), 1000);
        let mut coin_spends = vault.spend(
            coin,
            Conditions::new()
                .create_coin(eve.puzzle_hash, 1000, Memos::None)
                .assert_concurrent_spend(eve.coin_id()),
            vault.custody_hash,
            Some(unix_time()? + 1000),
        )?;
        Cat::spend_all(
            &mut ctx,
            &[CatSpend::new(
                Cat::new(eve, None, info),
                Spend::new(puzzle, NodePtr::NIL),
            )],
        )?;
        coin_spends.extend(ctx.take());

        let result = app
            .view_coin_spends(ViewCoinSpends {
                coin_spends: coin_spends.iter().map(json_spend).collect(),
                for_signing: true,
            })
            .await;
        let error = result.err().map(|error| error.to_string());
        assert_eq!(
            error
                .as_ref()
                .is_some_and(|error| error.contains("could take back the CAT")),
            !is_allowed,
            "{hidden_puzzle_hash:?}: {error:?}"
        );
    }

    Ok(())
}

/// Sending from a vault works the same as from any other wallet.
#[tokio::test]
async fn test_send_from_a_vault() -> Result<()> {
    let mut app = connected_app().await?;
    let config = VaultConfig::new(secret_key(1).public_key(), secret_key(2).public_key(), WAIT);
    let launcher_id = create_vault(&app, &config, &[]).await?;
    let address = vault_p2_puzzle_hash(launcher_id, 0);

    {
        let mut sim = app.sim.lock().await;
        for amount in [1000, 2000] {
            sim.new_coin(address, amount);
        }
    }

    app.import_vault(import(vault_id(launcher_id), Some(mnemonic(1))))
        .await?;
    app.consume_until(|event| matches!(event, SyncEvent::Subscribed))
        .await;

    let send = |amount: u64, auto_submit: bool| SendXch {
        address: Address::new(Bytes32::new([1; 32]), "txch".to_string())
            .encode()
            .expect("valid address"),
        amount: Amount::u64(amount),
        fee: Amount::u64(10),
        fee_per_cost: None,
        deduct_fee: false,
        coin_ids: None,
        memos: Vec::new(),
        clawback: None,
        confirmed_handles: Vec::new(),
        auto_submit,
    };

    // The app shows it first, and then asks to sign the same coin spends. That's checked like
    // anything else that comes in through the API.
    let response = app.send_xch(send(500, false)).await?;
    assert_eq!(response.coin_spends.len(), 2);
    assert_eq!(response.summary.fee, Amount::u64(10));
    assert_eq!(
        response.summary.inputs.len(),
        1,
        "the vault's own coin shouldn't be shown"
    );

    app.sign_coin_spends(SignCoinSpends {
        coin_spends: response.coin_spends,
        aggregated_signature: None,
        auto_submit: true,
        partial: false,
    })
    .await?;

    // Another can be made before the first is confirmed.
    app.send_xch(send(700, true)).await?;

    wait_until_confirmed(&app, 3000 - 1200 - 20).await?;

    Ok(())
}

/// Not everything that Sage makes can be recognized by the parser that requests are checked with.
/// It's signed anyway if it comes back the way it was made.
#[tokio::test]
async fn test_sign_what_sage_made_for_a_vault() -> Result<()> {
    let mut app = connected_app().await?;
    let config = VaultConfig::new(secret_key(1).public_key(), secret_key(2).public_key(), WAIT);
    let launcher_id = create_vault(&app, &config, &[]).await?;
    app.sim
        .lock()
        .await
        .new_coin(vault_p2_puzzle_hash(launcher_id, 0), 1000);

    app.import_vault(import(vault_id(launcher_id), Some(mnemonic(1))))
        .await?;
    app.consume_until(|event| matches!(event, SyncEvent::Subscribed))
        .await;

    let now = unix_time()?;
    app.send_xch(SendXch {
        address: Address::new(Bytes32::new([1; 32]), "txch".to_string())
            .encode()
            .expect("valid address"),
        amount: Amount::u64(600),
        fee: Amount::u64(0),
        fee_per_cost: None,
        deduct_fee: false,
        coin_ids: None,
        memos: Vec::new(),
        clawback: Some(now + 1000),
        confirmed_handles: Vec::new(),
        auto_submit: true,
    })
    .await?;
    wait_until_confirmed(&app, 400).await?;

    let coins = app
        .get_coins(GetCoins {
            asset_id: None,
            offset: 0,
            limit: 10,
            sort_mode: CoinSortMode::Amount,
            filter_mode: CoinFilterMode::Clawback,
            ascending: true,
        })
        .await?
        .coins;
    assert_eq!(coins.len(), 1);

    let response = app
        .combine(Combine {
            coin_ids: vec![coins[0].coin_id.clone()],
            fee: Amount::u64(0),
            fee_per_cost: None,
            auto_submit: false,
        })
        .await?;

    let sign = |coin_spends: Vec<CoinSpendJson>| SignCoinSpends {
        coin_spends,
        aggregated_signature: None,
        auto_submit: true,
        partial: false,
    };

    let mut changed = response.coin_spends.clone();
    changed.reverse();
    let error = app.sign_coin_spends(sign(changed)).await.unwrap_err();
    assert!(
        error.to_string().contains("can't tell everything"),
        "{error}"
    );

    app.sign_coin_spends(sign(response.coin_spends)).await?;
    wait_until_confirmed(&app, 1000).await?;

    Ok(())
}

/// Waits until nothing is pending, and the wallet has this much.
pub async fn wait_until_confirmed(app: &TestApp, balance: u64) -> Result<()> {
    timeout(Duration::from_secs(30), async {
        loop {
            let status = app.get_sync_status(GetSyncStatus {}).await?;
            let pending = app
                .get_pending_transactions(GetPendingTransactions {})
                .await?
                .transactions;

            if pending.is_empty() && status.selectable_balance == Amount::u64(balance) {
                return Ok(());
            }

            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await?
}
