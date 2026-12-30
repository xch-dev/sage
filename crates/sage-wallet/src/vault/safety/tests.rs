mod requests;
mod shared;
mod token_rules;
mod unsigned;

use chia_wallet_sdk::{
    chia::puzzle_types::Memos,
    clvm_traits::{FromClvm, clvm_quote},
    clvm_utils::ToTreeHash,
    clvmr::{Allocator, NodePtr, SExp},
    driver::{Cat, CatInfo, CatSpend, MipsSpend, P2Singleton, Vault, VaultVersion},
    prelude::*,
    puzzles::SINGLETON_LAUNCHER_HASH,
    test::{Simulator, sign_transaction},
    types::puzzles::{EverythingWithSingletonTailArgs, EverythingWithSingletonTailSolution},
};
use sage_database::{
    VaultCoin, VaultConfig, VaultHistory, VaultLayout, VaultMember, VaultRecoveryConfig,
    VaultRecoveryOrigin, VaultRecoveryRow, VaultSigners,
};

use crate::{
    CheckedVaultSpends, KeychainVaultSigner, VAULT_MESSAGE_MODE, VaultAction, VaultCheck,
    VaultMarker, VaultSafetyError, VaultStatus, WAIT, WalletError, build_vault, config, key,
    sign_vault_spends, spend_custody_side, spend_finish_side, spend_recovery_side, vault_hashes,
    vault_layout_hashes, vault_transaction_hash,
};

const EXPIRES_AT: u64 = 4_000_000_000;
const SPEND: VaultAction<'static> = VaultAction::Spend {
    can_last_forever: false,
};

/// A vault on a simulated chain, along with what Sage knows about it.
struct Test {
    sim: Simulator,
    vault: Vault,
    layout: VaultLayout,
    status: VaultStatus,
}

fn row(coin: Coin, inner_puzzle_hash: Option<Bytes32>) -> VaultCoin {
    VaultCoin {
        coin,
        inner_puzzle_hash,
        created_height: Some(1),
        spent_height: None,
        is_melted: false,
        is_settled: false,
        created_timestamp: None,
    }
}

fn hash_of(config: &VaultConfig) -> Bytes32 {
    vault_layout_hashes(&VaultLayout::Active(config.clone()))
        .expect("valid layout")
        .inner_puzzle_hash
        .into()
}

impl Test {
    /// A vault with custody key 1 and recovery key 2.
    fn new() -> anyhow::Result<Self> {
        Self::with(VaultLayout::Active(config(1, 2)), 1)
    }

    fn with(layout: VaultLayout, amount: u64) -> anyhow::Result<Self> {
        let mut sim = Simulator::new();
        let mut ctx = SpendContext::new();
        let payer = sim.bls(amount);
        let hashes = vault_layout_hashes(&layout)?;
        let launcher = Launcher::new(payer.coin.coin_id(), amount);
        let launcher_coin = launcher.coin();
        let (conditions, vault) = launcher.mint_vault(&mut ctx, hashes.inner_puzzle_hash, ())?;
        StandardLayer::new(payer.pk).spend(&mut ctx, payer.coin, conditions)?;
        sim.spend_coins(ctx.take(), &[payer.sk])?;

        let mut launcher_row = row(launcher_coin, None);
        launcher_row.spent_height = Some(1);

        let (config, recovery) = match &layout {
            VaultLayout::Active(config) => (config.clone(), None),
            VaultLayout::Recovering(recovery) => (
                VaultConfig {
                    custody: recovery.custody.clone(),
                    recovery: config(1, 2).recovery,
                    wait: recovery.wait,
                    version: recovery.version,
                },
                Some(VaultRecoveryRow {
                    inner_puzzle_hash: hashes.inner_puzzle_hash.into(),
                    custody_side_hash: hashes.custody_side_hash.into(),
                    finish_hash: hashes.recovery_hash.into(),
                    origin: VaultRecoveryOrigin::Unknown,
                }),
            ),
        };

        Ok(Self {
            sim,
            status: VaultStatus {
                history: VaultHistory {
                    coins: vec![
                        launcher_row,
                        row(vault.coin, Some(hashes.inner_puzzle_hash.into())),
                    ],
                },
                layout: Some(layout.clone()),
                recovery,
                config: Some(config),
            },
            vault,
            layout,
        })
    }

    fn recovering() -> anyhow::Result<Self> {
        let config = config(1, 2);
        Self::with(
            VaultLayout::Recovering(Box::new(VaultRecoveryConfig {
                custody: config.custody,
                wait: WAIT,
                version: config.version,
                target: crate::config(3, 2),
                amount: 1,
                is_sealed: true,
            })),
            1,
        )
    }

    fn launcher_id(&self) -> Bytes32 {
        self.vault.info.launcher_id
    }

    fn coin_id(&self) -> Bytes32 {
        self.vault.coin.coin_id()
    }

    fn address(&self) -> P2Singleton {
        P2Singleton::new(self.launcher_id(), 0)
    }

    /// Spends a coin at the vault's address, and returns the message that approves it.
    fn use_coin(
        &self,
        ctx: &mut SpendContext,
        coin: Coin,
        conditions: Conditions,
    ) -> anyhow::Result<Condition> {
        let delegated = ctx.delegated_spend(conditions)?;
        self.use_coin_with(ctx, coin, delegated)
    }

    fn use_coin_with(
        &self,
        ctx: &mut SpendContext,
        coin: Coin,
        delegated: Spend,
    ) -> anyhow::Result<Condition> {
        let spend = self.address().spend(
            ctx,
            self.vault.info.custody_hash.into(),
            self.vault.coin.amount,
            delegated,
        )?;
        ctx.spend(coin, spend)?;
        let hash: Bytes32 = ctx.tree_hash(delegated.puzzle).into();
        message(ctx, coin.coin_id(), &hash)
    }

    /// The conditions of a normal send.
    fn send(&mut self, ctx: &mut SpendContext) -> anyhow::Result<Vec<Condition>> {
        let address = self.address().tree_hash().into();
        let coin = self.sim.new_coin(address, 1000);
        let approval = self.use_coin(
            ctx,
            coin,
            Conditions::new()
                .create_coin(Bytes32::new([9; 32]), 900, Memos::None)
                .reserve_fee(100),
        )?;
        Ok(vec![self.recreate(), approval, expires()])
    }

    fn recreate(&self) -> Condition {
        Condition::CreateCoin(CreateCoin::new(
            self.vault.info.custody_hash.into(),
            self.vault.coin.amount,
            Memos::None,
        ))
    }

    fn names_coin(&self) -> Condition {
        Condition::AssertMyCoinId(AssertMyCoinId::new(self.coin_id()))
    }

    /// Finishes a transaction with a spend of the vault by custody key 1.
    fn custody(
        &self,
        ctx: &mut SpendContext,
        conditions: &[Condition],
    ) -> anyhow::Result<Vec<CoinSpend>> {
        spend_custody(ctx, &self.vault, &self.layout, 1, conditions)?;
        Ok(ctx.take())
    }

    /// Changes the vault to a new layout, and spends it once more with the new custody key.
    fn change(
        &self,
        ctx: &mut SpendContext,
        target: &VaultConfig,
        new_key: u64,
        edit: impl Fn(&mut Vec<Condition>),
        edit_first: impl Fn(&mut Vec<Condition>),
    ) -> anyhow::Result<Vec<CoinSpend>> {
        let built = build_vault(ctx, target)?;
        let hash = built.hashes.inner_puzzle_hash;

        let mut conditions = vec![
            Condition::CreateCoin(CreateCoin::new(
                hash.into(),
                self.vault.coin.amount,
                Memos::Some(built.memos),
            )),
            self.names_coin(),
            expires(),
        ];
        edit(&mut conditions);
        spend_custody(ctx, &self.vault, &self.layout, 1, &conditions)?;

        let child = self.vault.child(hash, self.vault.coin.amount);
        first_spend(ctx, &child, target, new_key, edit_first)?;
        Ok(ctx.take())
    }

    fn check(
        &self,
        action: VaultAction<'_>,
        coin_spends: Vec<CoinSpend>,
    ) -> Result<CheckedVaultSpends, WalletError> {
        let constants = AggSigConstants::from(&*TESTNET11_CONSTANTS);

        VaultCheck {
            launcher_id: self.launcher_id(),
            status: &self.status,
            keys: &[key(9).pk],
            agg_sig_constants: &constants,
            genesis_challenge: constants.me(),
            action,
        }
        .check(coin_spends)
    }

    #[track_caller]
    fn refuse(
        &self,
        action: VaultAction<'_>,
        coin_spends: Vec<CoinSpend>,
        error: VaultSafetyError,
    ) {
        let actual = match self.check(action, coin_spends) {
            Err(WalletError::VaultSafety(actual)) => Some(actual),
            Err(other) => panic!("expected {error:?}, got {other:?}"),
            Ok(_) => None,
        };
        assert_eq!(actual, Some(error));
    }

    /// Checks and signs a transaction, which then has to be valid on chain.
    async fn accept(
        &mut self,
        action: VaultAction<'_>,
        coin_spends: Vec<CoinSpend>,
        keys: &[u64],
    ) -> anyhow::Result<SpendBundle> {
        let hash = vault_transaction_hash(&coin_spends);
        let checked = self.check(action, coin_spends)?;
        let signer = KeychainVaultSigner::new(keys.iter().map(|&seed| key(seed).sk).collect());
        let bundle = sign_vault_spends(&signer, checked, hash, false).await?;
        self.sim.new_transaction(bundle.clone())?;
        Ok(bundle)
    }
}

fn expires() -> Condition {
    Condition::AssertBeforeSecondsAbsolute(AssertBeforeSecondsAbsolute::new(EXPIRES_AT))
}

fn message(ctx: &mut SpendContext, coin_id: Bytes32, message: &[u8]) -> anyhow::Result<Condition> {
    Ok(Condition::SendMessage(SendMessage::new(
        VAULT_MESSAGE_MODE,
        message.to_vec().into(),
        vec![ctx.alloc(&coin_id)?],
    )))
}

fn spend_custody(
    ctx: &mut SpendContext,
    vault: &Vault,
    layout: &VaultLayout,
    seed: u64,
    conditions: &[Condition],
) -> anyhow::Result<()> {
    let puzzle = ctx.alloc(&clvm_quote!(conditions.to_vec()))?;
    let delegated = Spend::new(puzzle, NodePtr::NIL);
    let spend = spend_custody_side(ctx, layout, delegated, &[key(seed).pk])?;
    vault.spend(ctx, &spend)?;
    Ok(())
}

fn first_spend(
    ctx: &mut SpendContext,
    vault: &Vault,
    config: &VaultConfig,
    seed: u64,
    edit: impl Fn(&mut Vec<Condition>),
) -> anyhow::Result<()> {
    let mut conditions = vec![
        Condition::CreateCoin(CreateCoin::new(
            vault.info.custody_hash.into(),
            vault.coin.amount,
            Memos::None,
        )),
        Condition::AssertMyCoinId(AssertMyCoinId::new(vault.coin.coin_id())),
        expires(),
    ];
    edit(&mut conditions);
    spend_custody(
        ctx,
        vault,
        &VaultLayout::Active(config.clone()),
        seed,
        &conditions,
    )
}

fn unchanged(_: &mut Vec<Condition>) {}

#[tokio::test]
async fn test_send() -> anyhow::Result<()> {
    let mut test = Test::new()?;
    let mut ctx = SpendContext::new();
    let conditions = test.send(&mut ctx)?;
    let coin_spends = test.custody(&mut ctx, &conditions)?;
    let bundle = test.accept(SPEND, coin_spends, &[1]).await?;

    // The vault moves on, and the same signature can't be used again.
    assert!(test.sim.new_transaction(bundle).is_err());
    Ok(())
}

#[test]
fn test_rule_1_conditions_are_quoted() -> anyhow::Result<()> {
    let mut test = Test::new()?;
    let mut ctx = SpendContext::new();
    let conditions = test.send(&mut ctx)?;

    // It returns its solution, so what's signed isn't what it does.
    let puzzle = ctx.alloc(&1)?;
    let solution = ctx.alloc(&conditions)?;
    let spend = spend_custody_side(
        &mut ctx,
        &test.layout,
        Spend::new(puzzle, solution),
        &[key(1).pk],
    )?;
    test.vault.spend(&mut ctx, &spend)?;
    test.refuse(SPEND, ctx.take(), VaultSafetyError::NotQuoted);

    // A condition with something extra at the end may mean something else to a node.
    let mut ctx = SpendContext::new();
    let conditions = test.send(&mut ctx)?;
    let mut list = Vec::new();
    for condition in &conditions[..2] {
        list.push(ctx.alloc(condition)?);
    }
    list.push(ctx.alloc(&(85, (EXPIRES_AT, (1, ()))))?);
    let puzzle = ctx.alloc(&clvm_quote!(list))?;
    let spend = spend_custody_side(
        &mut ctx,
        &test.layout,
        Spend::new(puzzle, NodePtr::NIL),
        &[key(1).pk],
    )?;
    test.vault.spend(&mut ctx, &spend)?;
    test.refuse(SPEND, ctx.take(), VaultSafetyError::UnexpectedCondition);

    Ok(())
}

#[tokio::test]
async fn test_rule_2_spends_work_once() -> anyhow::Result<()> {
    let mut test = Test::new()?;
    let mut ctx = SpendContext::new();
    let conditions = [test.recreate(), expires()];
    let coin_spends = test.custody(&mut ctx, &conditions)?;
    test.refuse(SPEND, coin_spends, VaultSafetyError::Reusable);

    // Naming the wrong coin doesn't help.
    let wrong = Condition::AssertMyCoinId(AssertMyCoinId::new(Bytes32::new([3; 32])));
    let coin_spends = test.custody(&mut ctx, &[test.recreate(), wrong, expires()])?;
    test.refuse(SPEND, coin_spends, VaultSafetyError::WrongCoinNamed);

    let conditions = [test.recreate(), test.names_coin(), expires()];
    let coin_spends = test.custody(&mut ctx, &conditions)?;
    test.accept(SPEND, coin_spends, &[1]).await?;
    Ok(())
}

#[test]
fn test_rule_2_messages_are_accounted_for() -> anyhow::Result<()> {
    let mut test = Test::new()?;
    let address: Bytes32 = test.address().tree_hash().into();

    // One coin is approved, but its spend isn't shown.
    let mut ctx = SpendContext::new();
    let mut conditions = test.send(&mut ctx)?;
    let hidden = test.sim.new_coin(address, 5000);
    let mut other = SpendContext::new();
    let delegated =
        other.delegated_spend(Conditions::new().create_coin(address, 1, Memos::None))?;
    let hash: Bytes32 = other.tree_hash(delegated.puzzle).into();
    conditions.push(message(&mut ctx, hidden.coin_id(), &hash)?);
    let coin_spends = test.custody(&mut ctx, &conditions)?;
    test.refuse(
        SPEND,
        coin_spends,
        VaultSafetyError::MissingSpend(hidden.coin_id()),
    );

    // The spend that's shown isn't the one that's approved.
    let mut conditions = test.send(&mut ctx)?;
    let coin = test.sim.new_coin(address, 5000);
    test.use_coin(&mut ctx, coin, Conditions::new().reserve_fee(1))?;
    conditions.push(message(&mut ctx, coin.coin_id(), &hash)?);
    let coin_spends = test.custody(&mut ctx, &conditions)?;
    test.refuse(
        SPEND,
        coin_spends,
        VaultSafetyError::WrongApproval(coin.coin_id()),
    );

    // Neither is a message that isn't an approval at all.
    let mut conditions = test.send(&mut ctx)?;
    let coin = test.sim.new_coin(address, 5000);
    test.use_coin(&mut ctx, coin, Conditions::new().reserve_fee(1))?;
    conditions.push(message(&mut ctx, coin.coin_id(), b"hello")?);
    let coin_spends = test.custody(&mut ctx, &conditions)?;
    test.refuse(
        SPEND,
        coin_spends,
        VaultSafetyError::WrongApproval(coin.coin_id()),
    );

    Ok(())
}

#[test]
fn test_rule_2_messages_name_one_coin() -> anyhow::Result<()> {
    let mut test = Test::new()?;
    let mut ctx = SpendContext::new();

    // From the vault's puzzle to any coin with a puzzle hash, from its coin, and to nobody.
    for mode in [0x12, 0x3f, 0x10] {
        let mut conditions = test.send(&mut ctx)?;
        let Condition::SendMessage(approval) = conditions[1].clone() else {
            unreachable!();
        };
        conditions[1] = Condition::SendMessage(SendMessage { mode, ..approval });
        // Not all of these are valid, but they're refused before that matters.
        let coin_spends = test.custody(&mut ctx, &conditions)?;
        test.refuse(SPEND, coin_spends, VaultSafetyError::UnsupportedMessage);
    }

    Ok(())
}

#[test]
fn test_rule_2_approved_puzzles_are_quoted() -> anyhow::Result<()> {
    let mut test = Test::new()?;
    let mut ctx = SpendContext::new();
    let address = test.address().tree_hash().into();
    let coin = test.sim.new_coin(address, 1000);

    // It returns its solution, which could be replaced after it's signed.
    let puzzle = ctx.alloc(&1)?;
    let solution = ctx.alloc(&Conditions::new().reserve_fee(1000))?;
    let approval = test.use_coin_with(&mut ctx, coin, Spend::new(puzzle, solution))?;
    let coin_spends = test.custody(&mut ctx, &[test.recreate(), approval, expires()])?;
    test.refuse(SPEND, coin_spends, VaultSafetyError::NotQuoted);

    Ok(())
}

#[tokio::test]
async fn test_rule_3_changes_name_their_coin() -> anyhow::Result<()> {
    let mut test = Test::new()?;
    let mut ctx = SpendContext::new();
    let target = config(3, 2);
    let action = VaultAction::ChangeKeys { target: &target };
    let unnamed = |conditions: &mut Vec<Condition>| {
        conditions.retain(|condition| !matches!(condition, Condition::AssertMyCoinId(_)));
    };

    let coin_spends = test.change(&mut ctx, &target, 3, unnamed, unchanged)?;
    test.refuse(action, coin_spends, VaultSafetyError::Reusable);

    let coin_spends = test.change(&mut ctx, &target, 3, unchanged, unnamed)?;
    test.refuse(action, coin_spends, VaultSafetyError::Reusable);

    // Using another coin makes it work once, but not on this vault coin only.
    let address = test.address().tree_hash().into();
    let coin = test.sim.new_coin(address, 1000);
    let approval = test.use_coin(&mut ctx, coin, Conditions::new().reserve_fee(1000))?;
    let coin_spends = test.change(
        &mut ctx,
        &target,
        3,
        |conditions| conditions[1] = approval.clone(),
        unchanged,
    )?;
    test.refuse(action, coin_spends, VaultSafetyError::CoinNotNamed);

    // The same goes for what the new keys sign.
    let new_hash = vault_hashes(&target)?.inner_puzzle_hash.into();
    let delegated = ctx.delegated_spend(Conditions::new().reserve_fee(1000))?;
    let spend = test
        .address()
        .spend(&mut ctx, new_hash, test.vault.coin.amount, delegated)?;
    ctx.spend(coin, spend)?;
    let message_hash: Bytes32 = ctx.tree_hash(delegated.puzzle).into();
    let approval = message(&mut ctx, coin.coin_id(), &message_hash)?;
    let coin_spends = test.change(&mut ctx, &target, 3, unchanged, |conditions| {
        unnamed(conditions);
        conditions.push(approval.clone());
    })?;
    test.refuse(action, coin_spends, VaultSafetyError::CoinNotNamed);

    let coin_spends = test.change(&mut ctx, &target, 3, unchanged, unchanged)?;
    test.accept(action, coin_spends, &[1, 3]).await?;

    let mut test = Test::recovering()?;
    let target = config(1, 4);
    let action = VaultAction::StopRecovery { target: &target };
    let coin_spends = test.change(&mut ctx, &target, 1, unnamed, unchanged)?;
    test.refuse(action, coin_spends, VaultSafetyError::Reusable);
    let coin_spends = test.change(&mut ctx, &target, 1, unchanged, unchanged)?;
    test.accept(action, coin_spends, &[1]).await?;

    Ok(())
}

#[tokio::test]
async fn test_rule_4_everything_expires() -> anyhow::Result<()> {
    let mut test = Test::new()?;
    let mut ctx = SpendContext::new();
    let forever = |conditions: &mut Vec<Condition>| {
        conditions
            .retain(|condition| !matches!(condition, Condition::AssertBeforeSecondsAbsolute(_)));
    };

    let target = config(3, 2);
    let action = VaultAction::ChangeKeys { target: &target };
    let coin_spends = test.change(&mut ctx, &target, 3, forever, unchanged)?;
    test.refuse(action, coin_spends, VaultSafetyError::NoExpiration);
    let coin_spends = test.change(&mut ctx, &target, 3, unchanged, forever)?;
    test.refuse(action, coin_spends, VaultSafetyError::NoExpiration);

    let vault_config = config(1, 2);
    let (spend, recovery) = spend_recovery_side(
        &mut ctx,
        &vault_config,
        target,
        1,
        Conditions::new(),
        &[key(2).pk],
    )?;
    test.vault.spend(&mut ctx, &spend)?;
    test.refuse(
        VaultAction::StartRecovery {
            recovery: &recovery,
        },
        ctx.take(),
        VaultSafetyError::NoExpiration,
    );

    let mut conditions = test.send(&mut ctx)?;
    forever(&mut conditions);
    let coin_spends = test.custody(&mut ctx, &conditions)?;
    test.refuse(SPEND, coin_spends.clone(), VaultSafetyError::NoExpiration);

    // An offer can last forever, if that's what the user chose.
    let action = VaultAction::Spend {
        can_last_forever: true,
    };
    test.accept(action, coin_spends, &[1]).await?;
    Ok(())
}

#[test]
fn test_rule_5_nothing_else_is_allowed() -> anyhow::Result<()> {
    let mut test = Test::new()?;
    let mut ctx = SpendContext::new();
    let named = test.names_coin();

    let extra = Conditions::new()
        .reserve_fee(0)
        .create_coin_announcement(Bytes::default())
        .create_puzzle_announcement(Bytes::default())
        .assert_puzzle_announcement(Bytes32::default())
        .assert_concurrent_spend(Bytes32::default())
        .assert_my_amount(1)
        .assert_seconds_relative(1)
        .assert_seconds_absolute(1)
        .assert_height_absolute(1)
        .agg_sig_me(key(1).pk, Bytes::default())
        .agg_sig_unsafe(key(1).pk, b"hello".to_vec().into())
        .receive_message(VAULT_MESSAGE_MODE, Bytes::default(), vec![NodePtr::NIL])
        .remark(NodePtr::NIL)
        .softfork(1, NodePtr::NIL);

    for condition in extra {
        for named in [None, Some(named.clone())] {
            let mut conditions = test.send(&mut ctx)?;
            conditions.push(condition.clone());
            conditions.extend(named);
            let coin_spends = test.custody(&mut ctx, &conditions)?;
            test.refuse(SPEND, coin_spends, VaultSafetyError::UnexpectedCondition);
        }
    }

    // An unknown condition does nothing yet, but it could after a fork.
    let mut conditions = test.send(&mut ctx)?;
    conditions.push(Condition::Other(ctx.alloc(&(200, ()))?));
    let coin_spends = test.custody(&mut ctx, &conditions)?;
    test.refuse(SPEND, coin_spends, VaultSafetyError::UnexpectedCondition);

    Ok(())
}

#[tokio::test]
async fn test_rule_5_coins_are_markers_or_launchers() -> anyhow::Result<()> {
    let mut test = Test::new()?;
    let mut ctx = SpendContext::new();
    let genesis = TESTNET11_CONSTANTS.genesis_challenge;

    let coin = Condition::CreateCoin(CreateCoin::new(Bytes32::new([4; 32]), 0, Memos::None));
    let mut conditions = test.send(&mut ctx)?;
    conditions.extend([coin, test.names_coin()]);
    let coin_spends = test.custody(&mut ctx, &conditions)?;
    test.refuse(SPEND, coin_spends, VaultSafetyError::UnexpectedCoin);

    // Markers of another vault, network or key, and one that's worth something.
    let markers = [
        VaultMarker::sign(&key(2).sk, genesis, Bytes32::new([4; 32])),
        VaultMarker::sign(&key(2).sk, Bytes32::default(), test.launcher_id()),
        VaultMarker::sign(&key(1).sk, genesis, test.launcher_id()),
    ];
    for marker in markers {
        let marker = Condition::CreateCoin(marker.create_coin(&mut ctx)?);
        let mut conditions = test.send(&mut ctx)?;
        conditions.extend([marker, test.names_coin()]);
        let coin_spends = test.custody(&mut ctx, &conditions)?;
        test.refuse(SPEND, coin_spends, VaultSafetyError::UnexpectedCoin);
    }

    let marker = VaultMarker::sign(&key(2).sk, genesis, test.launcher_id());
    let mut worth_more = marker.create_coin(&mut ctx)?;
    worth_more.amount = 2;
    let mut conditions = test.send(&mut ctx)?;
    conditions.extend([Condition::CreateCoin(worth_more), test.names_coin()]);
    let coin_spends = test.custody(&mut ctx, &conditions)?;
    test.refuse(SPEND, coin_spends, VaultSafetyError::UnexpectedCoin);

    // The right one has to name the vault coin.
    let marker = Condition::CreateCoin(marker.create_coin(&mut ctx)?);
    let mut conditions = test.send(&mut ctx)?;
    conditions.push(marker.clone());
    let coin_spends = test.custody(&mut ctx, &conditions)?;
    test.refuse(SPEND, coin_spends, VaultSafetyError::CoinNotNamed);

    let mut conditions = test.send(&mut ctx)?;
    conditions.extend([marker, test.names_coin()]);
    let coin_spends = test.custody(&mut ctx, &conditions)?;
    test.accept(SPEND, coin_spends, &[1]).await?;
    Ok(())
}

#[tokio::test]
async fn test_rule_5_launchers_are_spent_as_planned() -> anyhow::Result<()> {
    let mut test = Test::new()?;
    let mut ctx = SpendContext::new();
    let address = test.address().tree_hash().into();

    let launcher_coin = Coin::new(test.coin_id(), SINGLETON_LAUNCHER_HASH.into(), 0);
    let create = Condition::CreateCoin(CreateCoin::new(
        SINGLETON_LAUNCHER_HASH.into(),
        0,
        Memos::None,
    ));

    // Its spend is missing, so anyone could decide what it becomes.
    let mut conditions = test.send(&mut ctx)?;
    conditions.extend([create.clone(), test.names_coin()]);
    let coin_spends = test.custody(&mut ctx, &conditions)?;
    test.refuse(
        SPEND,
        coin_spends,
        VaultSafetyError::MissingSpend(launcher_coin.coin_id()),
    );

    for is_asserted in [false, true] {
        let coin = test.sim.new_coin(address, 1000);
        let launcher =
            Launcher::from_coin(launcher_coin, Conditions::new()).with_singleton_amount(1);
        let (mint, _coin) = launcher.spend(&mut ctx, Bytes32::new([5; 32]), ())?;
        let asserts = if is_asserted { mint } else { Conditions::new() };
        let approval = test.use_coin(&mut ctx, coin, asserts.reserve_fee(1))?;
        let coin_spends = test.custody(
            &mut ctx,
            &[
                test.recreate(),
                approval,
                expires(),
                create.clone(),
                test.names_coin(),
            ],
        )?;

        if is_asserted {
            test.accept(SPEND, coin_spends, &[1]).await?;
        } else {
            test.refuse(
                SPEND,
                coin_spends,
                VaultSafetyError::WrongApproval(launcher_coin.coin_id()),
            );
        }
    }

    Ok(())
}

#[tokio::test]
async fn test_rule_6_keys_never_return() -> anyhow::Result<()> {
    let mut test = Test::new()?;
    let mut ctx = SpendContext::new();
    let target = config(3, 2);
    let action = VaultAction::ChangeKeys { target: &target };
    let coin_spends = test.change(&mut ctx, &target, 3, unchanged, unchanged)?;

    let vault_config = config(1, 2);
    let (spend, recovery) = spend_recovery_side(
        &mut ctx,
        &vault_config,
        target.clone(),
        1,
        Conditions::new().assert_before_seconds_absolute(EXPIRES_AT),
        &[key(2).pk],
    )?;
    test.vault.spend(&mut ctx, &spend)?;
    let start = VaultAction::StartRecovery {
        recovery: &recovery,
    };
    let start_spends = ctx.take();

    // The vault had the target's keys between its launcher and now.
    let known = test.status.history.clone();
    let earlier = row(test.vault.coin, Some(hash_of(&target)));
    test.status.history.coins.insert(1, earlier);
    test.refuse(action, coin_spends.clone(), VaultSafetyError::EarlierKeys);
    test.refuse(start, start_spends.clone(), VaultSafetyError::EarlierKeys);

    // It isn't known what it had.
    test.status.history.coins[1].inner_puzzle_hash = None;
    test.refuse(
        action,
        coin_spends.clone(),
        VaultSafetyError::IncompleteHistory,
    );
    test.refuse(start, start_spends, VaultSafetyError::IncompleteHistory);

    // Changing to what it already has isn't a change.
    let same = config(1, 2);
    let same_spends = test.change(&mut ctx, &same, 1, unchanged, unchanged)?;
    test.status.history = known;
    test.refuse(
        VaultAction::ChangeKeys { target: &same },
        same_spends,
        VaultSafetyError::EarlierKeys,
    );

    test.accept(action, coin_spends, &[1, 3]).await?;
    Ok(())
}

#[tokio::test]
async fn test_stopping_can_return_to_the_same_keys() -> anyhow::Result<()> {
    let mut test = Test::recovering()?;
    let mut ctx = SpendContext::new();
    let before = config(1, 2);
    let current = test.status.history.coins[1];
    test.status
        .history
        .coins
        .insert(1, row(current.coin, Some(hash_of(&before))));

    let action = VaultAction::StopRecovery { target: &before };
    let coin_spends = test.change(&mut ctx, &before, 1, unchanged, unchanged)?;
    test.accept(action, coin_spends, &[1]).await?;

    // It can't be used to go back to anything older.
    let mut test = Test::recovering()?;
    let older = config(5, 2);
    let current = test.status.history.coins[1];
    test.status.history.coins.splice(
        1..1,
        [older.clone(), before].map(|config| row(current.coin, Some(hash_of(&config)))),
    );
    let coin_spends = test.change(&mut ctx, &older, 5, unchanged, unchanged)?;
    test.refuse(
        VaultAction::StopRecovery { target: &older },
        coin_spends,
        VaultSafetyError::EarlierKeys,
    );

    Ok(())
}

#[test]
fn test_keys_only_change_when_asked() -> anyhow::Result<()> {
    let test = Test::new()?;
    let mut ctx = SpendContext::new();
    let target = config(3, 2);
    let other = config(4, 2);
    let action = VaultAction::ChangeKeys { target: &target };

    let coin_spends = test.change(&mut ctx, &target, 3, unchanged, unchanged)?;
    test.refuse(SPEND, coin_spends.clone(), VaultSafetyError::KeysChanged);
    test.refuse(
        VaultAction::ChangeKeys { target: &other },
        coin_spends.clone(),
        VaultSafetyError::KeysChanged,
    );

    // The new keys are proven to work, and the vault says what they are.
    test.refuse(
        action,
        coin_spends[..1].to_vec(),
        VaultSafetyError::MissingFirstSpend,
    );
    let forget = |conditions: &mut Vec<Condition>| {
        conditions[0] = Condition::CreateCoin(CreateCoin::new(hash_of(&target), 1, Memos::None));
    };
    let coin_spends = test.change(&mut ctx, &target, 3, forget, unchanged)?;
    test.refuse(action, coin_spends, VaultSafetyError::MissingMemo);

    // The first spend can't change them again.
    let change_again = |conditions: &mut Vec<Condition>| {
        conditions[0] = Condition::CreateCoin(CreateCoin::new(hash_of(&other), 1, Memos::None));
    };
    let coin_spends = test.change(&mut ctx, &target, 3, unchanged, change_again)?;
    test.refuse(action, coin_spends, VaultSafetyError::KeysChanged);

    // Neither can the vault be closed, or change its amount.
    let melt = Condition::MeltSingleton(MeltSingleton::default());
    let coin_spends = test.custody(&mut ctx, &[melt, test.names_coin(), expires()])?;
    test.refuse(SPEND, coin_spends, VaultSafetyError::Melted);

    let more = Condition::CreateCoin(CreateCoin::new(
        test.vault.info.custody_hash.into(),
        3,
        Memos::None,
    ));
    let coin_spends = test.custody(&mut ctx, &[more, test.names_coin(), expires()])?;
    test.refuse(SPEND, coin_spends, VaultSafetyError::KeysChanged);

    Ok(())
}

#[test]
fn test_vault_has_to_be_current_and_known() -> anyhow::Result<()> {
    let mut test = Test::new()?;
    let mut ctx = SpendContext::new();
    let conditions = test.send(&mut ctx)?;
    let coin_spends = test.custody(&mut ctx, &conditions)?;
    let known = test.status.clone();

    // The vault has moved on.
    let mut moved = row(
        Coin::new(test.coin_id(), test.vault.coin.puzzle_hash, 1),
        Some(test.vault.info.custody_hash.into()),
    );
    test.status.history.coins[1].spent_height = Some(2);
    test.status.history.coins.push(moved);
    test.refuse(SPEND, coin_spends.clone(), VaultSafetyError::NotCurrent);

    moved.spent_height = Some(3);
    test.status.history.coins[2] = moved;
    test.refuse(SPEND, coin_spends.clone(), VaultSafetyError::NotSynced);

    test.status.history.coins[2].is_melted = true;
    test.refuse(SPEND, coin_spends.clone(), VaultSafetyError::Closed);

    test.status = known.clone();
    test.status.layout = None;
    test.refuse(SPEND, coin_spends.clone(), VaultSafetyError::UnknownLayout);

    test.status.layout = Some(VaultLayout::Active(config(3, 2)));
    test.refuse(SPEND, coin_spends.clone(), VaultSafetyError::UnknownLayout);

    test.status = known;
    test.refuse(
        SPEND,
        coin_spends[..1].to_vec(),
        VaultSafetyError::NoVaultSpend,
    );

    let mut twice = coin_spends.clone();
    twice.push(coin_spends[0].clone());
    test.refuse(
        SPEND,
        twice,
        VaultSafetyError::DuplicateSpend(coin_spends[0].coin.coin_id()),
    );

    let mut wrong = coin_spends.clone();
    wrong[0].puzzle_reveal = wrong[1].puzzle_reveal.clone();
    test.refuse(
        SPEND,
        wrong,
        VaultSafetyError::WrongPuzzle(coin_spends[0].coin.coin_id()),
    );

    Ok(())
}

#[test]
fn test_vault_is_spent_once() -> anyhow::Result<()> {
    let mut test = Test::new()?;
    let mut ctx = SpendContext::new();
    let conditions = test.send(&mut ctx)?;
    spend_custody(&mut ctx, &test.vault, &test.layout, 1, &conditions)?;
    let child = test.vault.child(test.vault.info.custody_hash, 1);
    first_spend(&mut ctx, &child, &config(1, 2), 1, unchanged)?;
    test.refuse(SPEND, ctx.take(), VaultSafetyError::ExtraVaultSpend);
    Ok(())
}

#[test]
fn test_keys_sign_nothing_else() -> anyhow::Result<()> {
    let mut test = Test::new()?;
    let mut ctx = SpendContext::new();

    // The third one is the vault's key in Sage, whatever the vault uses now.
    for seed in [1, 2, 9] {
        // Another coin asks one of the vault's keys to sign whatever it wants.
        for conditions in [
            Conditions::new().agg_sig_me(key(seed).pk, b"hello".to_vec().into()),
            Conditions::new().agg_sig_unsafe(key(seed).pk, b"hello".to_vec().into()),
            Conditions::new().agg_sig_puzzle(key(seed).pk, b"hello".to_vec().into()),
        ] {
            let puzzle = ctx.alloc(&clvm_quote!(conditions))?;
            let puzzle_hash = ctx.tree_hash(puzzle).into();
            let coin = test.sim.new_coin(puzzle_hash, 1);
            ctx.spend(coin, Spend::new(puzzle, NodePtr::NIL))?;

            let conditions = test.send(&mut ctx)?;
            let coin_spends = test.custody(&mut ctx, &conditions)?;
            test.refuse(SPEND, coin_spends, VaultSafetyError::UnexpectedSignature);
        }
    }

    Ok(())
}

#[tokio::test]
async fn test_signer_only_signs_what_was_confirmed() -> anyhow::Result<()> {
    let mut test = Test::new()?;
    let mut ctx = SpendContext::new();
    let conditions = test.send(&mut ctx)?;
    let coin_spends = test.custody(&mut ctx, &conditions)?;
    let hash = vault_transaction_hash(&coin_spends);
    let checked = test.check(SPEND, coin_spends.clone())?;
    let signer = KeychainVaultSigner::new(vec![key(1).sk]);

    assert!(matches!(
        sign_vault_spends(&signer, checked.clone(), Bytes32::default(), false).await,
        Err(WalletError::VaultSafety(VaultSafetyError::NotConfirmed))
    ));

    // The recovery key can't sign for the custody key.
    let other = KeychainVaultSigner::new(vec![key(2).sk]);
    assert!(matches!(
        sign_vault_spends(&other, checked.clone(), hash, true).await,
        Err(WalletError::ViewOnlyVault)
    ));

    let bundle = sign_vault_spends(&signer, checked, hash, false).await?;
    assert_eq!(
        bundle.aggregated_signature,
        sign_transaction(&coin_spends, &[key(1).sk])?
    );
    Ok(())
}

#[tokio::test]
async fn test_create() -> anyhow::Result<()> {
    let mut test = Test::new()?;
    let mut ctx = SpendContext::new();
    let target = config(1, 2);
    let action = VaultAction::Create { target: &target };
    let payer = test.sim.bls(1);

    for case in [
        "no memo",
        "wrong keys",
        "no first spend",
        "not new",
        "valid",
    ] {
        let built = build_vault(&mut ctx, &target)?;
        let memos = if case == "no memo" {
            NodePtr::NIL
        } else {
            built.memos
        };
        let (conditions, vault) = Launcher::new(payer.coin.coin_id(), 1).mint_vault(
            &mut ctx,
            built.hashes.inner_puzzle_hash,
            memos,
        )?;
        StandardLayer::new(payer.pk).spend(&mut ctx, payer.coin, conditions)?;

        // Creating a vault is the only thing that never expires.
        if case != "no first spend" {
            first_spend(&mut ctx, &vault, &target, 1, |conditions| {
                conditions.pop();
            })?;
        }

        let coin_spends = ctx.take();
        let mut created = Test::new()?;
        created.vault = vault;

        let error = match case {
            "no memo" => VaultSafetyError::MissingMemo,
            "wrong keys" => VaultSafetyError::WrongKeys,
            "no first spend" => VaultSafetyError::MissingFirstSpend,
            "not new" => VaultSafetyError::ExtraVaultSpend,
            _ => {
                created.status.history.coins.clear();
                let checked = created.check(action, coin_spends.clone())?;
                // Whoever pays for it signs separately.
                assert!(checked.needs_other_signatures());
                assert_eq!(checked.requests().len(), 1);
                let signature = sign_transaction(&coin_spends, &[payer.sk.clone(), key(1).sk])?;
                test.sim
                    .new_transaction(SpendBundle::new(coin_spends, signature))?;
                continue;
            }
        };

        if case != "not new" {
            created.status.history.coins.clear();
        }

        let other = config(3, 2);
        let action = if case == "wrong keys" {
            VaultAction::Create { target: &other }
        } else {
            action
        };
        created.refuse(action, coin_spends, error);
    }

    Ok(())
}

#[tokio::test]
async fn test_start_and_finish_a_recovery() -> anyhow::Result<()> {
    let mut test = Test::new()?;
    let mut ctx = SpendContext::new();
    let vault_config = config(1, 2);
    let target = config(3, 2);

    let (spend, recovery) = spend_recovery_side(
        &mut ctx,
        &vault_config,
        target.clone(),
        1,
        Conditions::new().assert_before_seconds_absolute(EXPIRES_AT),
        &[key(2).pk],
    )?;
    test.vault.spend(&mut ctx, &spend)?;
    let coin_spends = ctx.take();
    let start = VaultAction::StartRecovery {
        recovery: &recovery,
    };

    test.refuse(SPEND, coin_spends.clone(), VaultSafetyError::UnexpectedSide);
    let unsealed = VaultRecoveryConfig {
        is_sealed: false,
        ..recovery.clone()
    };
    test.refuse(
        VaultAction::StartRecovery {
            recovery: &unsealed,
        },
        coin_spends.clone(),
        VaultSafetyError::UnsealedRecovery,
    );
    let other = VaultRecoveryConfig {
        target: config(4, 2),
        ..recovery.clone()
    };
    test.refuse(
        VaultAction::StartRecovery { recovery: &other },
        coin_spends.clone(),
        VaultSafetyError::WrongKeys,
    );

    test.accept(start, coin_spends, &[2]).await?;

    // Once the wait is over, the new key takes over in the same transaction.
    let mut test = Test::recovering()?;
    test.sim.pass_time(WAIT * 2);
    let finishing = VaultAction::FinishRecovery { target: &target };
    let finish = |ctx: &mut SpendContext,
                  test: &Test,
                  edit: &dyn Fn(&mut Vec<Condition>)|
     -> anyhow::Result<Vec<CoinSpend>> {
        let spend: MipsSpend = spend_finish_side(ctx, &recovery)?;
        test.vault.spend(ctx, &spend)?;
        let child = test.vault.child(
            vault_layout_hashes(&VaultLayout::Active(target.clone()))?.inner_puzzle_hash,
            1,
        );
        first_spend(ctx, &child, &target, 3, edit)?;
        Ok(ctx.take())
    };

    let coin_spends = finish(&mut ctx, &test, &|conditions| {
        conditions.remove(1);
    })?;
    test.refuse(finishing, coin_spends, VaultSafetyError::Reusable);

    let coin_spends = finish(&mut ctx, &test, &unchanged)?;
    test.refuse(SPEND, coin_spends.clone(), VaultSafetyError::Recovering);

    // It's also possible without the new key, which takes no signature at all.
    let alone = test.check(finishing, coin_spends[..1].to_vec())?;
    assert!(alone.requests().is_empty() && !alone.needs_other_signatures());

    test.accept(finishing, coin_spends, &[3]).await?;
    Ok(())
}

#[test]
fn test_puzzle_signed_recovery_keys_name_the_coin() -> anyhow::Result<()> {
    let vault_config = VaultConfig {
        recovery: VaultSigners::single(VaultMember::custody(key(2).pk)),
        ..config(1, 2)
    };
    let test = Test::with(VaultLayout::Active(vault_config.clone()), 1)?;
    let mut ctx = SpendContext::new();
    let (spend, recovery) = spend_recovery_side(
        &mut ctx,
        &vault_config,
        config(3, 2),
        1,
        Conditions::new().assert_before_seconds_absolute(EXPIRES_AT),
        &[key(2).pk],
    )?;
    test.vault.spend(&mut ctx, &spend)?;
    test.refuse(
        VaultAction::StartRecovery {
            recovery: &recovery,
        },
        ctx.take(),
        VaultSafetyError::CoinNotNamed,
    );
    Ok(())
}

/// The vault approves the amount of a token that it issues, which isn't a delegated puzzle.
#[tokio::test]
async fn test_issue_token() -> anyhow::Result<()> {
    let mut test = Test::new()?;
    let mut ctx = SpendContext::new();
    let address: Bytes32 = test.address().tree_hash().into();

    for (launcher_id, amount, is_right) in [
        (test.launcher_id(), vec![1], false),
        (Bytes32::new([6; 32]), vec![], false),
        (test.launcher_id(), vec![], true),
    ] {
        let tail = EverythingWithSingletonTailArgs::new(launcher_id, Bytes::default());
        let program = ctx.curry(tail)?;
        let solution = ctx.alloc(&EverythingWithSingletonTailSolution::new(
            test.vault.info.custody_hash.into(),
        ))?;

        let funds = test.sim.new_coin(address, 1000);
        let (issue, cats) = Cat::issue(
            &mut ctx,
            funds.coin_id(),
            None,
            1000,
            RunCatTail::new(None, program, solution),
            Conditions::new().create_coin(address, 1000, Memos::None),
        )?;
        let eve_id = cats[0].coin.parent_coin_info;

        let approval = test.use_coin(&mut ctx, funds, issue)?;
        let amount = message(&mut ctx, eve_id, &amount)?;
        let coin_spends =
            test.custody(&mut ctx, &[test.recreate(), approval, amount, expires()])?;

        if is_right {
            test.accept(SPEND, coin_spends, &[1]).await?;
        } else {
            test.refuse(SPEND, coin_spends, VaultSafetyError::WrongApproval(eve_id));
        }
    }

    Ok(())
}

/// The vault only approves how much is issued. If the rest was in the solution, it could be replaced
/// after it's signed.
#[test]
fn test_issued_token_goes_where_its_puzzle_says() -> anyhow::Result<()> {
    let mut test = Test::new()?;
    let mut ctx = SpendContext::new();
    let address: Bytes32 = test.address().tree_hash().into();
    let tail = EverythingWithSingletonTailArgs::new(test.launcher_id(), Bytes::default());
    let program = ctx.curry(tail)?;
    let solution = ctx.alloc(&EverythingWithSingletonTailSolution::new(
        test.vault.info.custody_hash.into(),
    ))?;

    // It returns its solution.
    let puzzle = ctx.alloc(&1)?;
    let info = CatInfo::new(
        ctx.tree_hash(program).into(),
        None,
        ctx.tree_hash(puzzle).into(),
    );
    let funds = test.sim.new_coin(address, 1000);
    let coin = Coin::new(funds.coin_id(), info.puzzle_hash().into(), 1000);
    let conditions = ctx.alloc(
        &Conditions::new()
            .create_coin(address, 1000, Memos::None)
            .run_cat_tail(None, program, solution),
    )?;
    let spend = CatSpend::new(Cat::new(coin, None, info), Spend::new(puzzle, conditions));
    Cat::spend_all(&mut ctx, &[spend])?;

    let approval = test.use_coin(
        &mut ctx,
        funds,
        Conditions::new().create_coin(coin.puzzle_hash, coin.amount, Memos::None),
    )?;
    let amount = message(&mut ctx, coin.coin_id(), &[])?;
    let coin_spends = test.custody(&mut ctx, &[test.recreate(), approval, amount, expires()])?;
    test.refuse(SPEND, coin_spends, VaultSafetyError::NotQuoted);

    Ok(())
}

/// Requests that Sage didn't make also have to make sense to the SDK's parser.
/// The solution can say something else than what's approved, which the puzzle ignores.
#[test]
fn test_approvals_have_to_be_what_runs() -> anyhow::Result<()> {
    let mut test = Test::new()?;
    let mut ctx = SpendContext::new();
    let coin = test.sim.new_coin(test.address().tree_hash().into(), 1000);

    let [approved, shown] = [[66; 32], [9; 32]].map(|puzzle_hash| {
        ctx.delegated_spend(Conditions::new().create_coin(
            Bytes32::new(puzzle_hash),
            1000,
            Memos::None,
        ))
    });
    let (approved, shown) = (approved?, shown?);

    test.use_coin_with(&mut ctx, coin, Spend::new(shown.puzzle, approved.puzzle))?;
    let hash: Bytes32 = ctx.tree_hash(approved.puzzle).into();
    let approval = message(&mut ctx, coin.coin_id(), &hash)?;
    let coin_spends = test.custody(&mut ctx, &[test.recreate(), approval, expires()])?;

    assert!(matches!(
        test.check(SPEND, coin_spends),
        Err(WalletError::VaultSafety(VaultSafetyError::WrongApproval(coin_id)))
            if coin_id == coin.coin_id()
    ));

    Ok(())
}

/// Changes every part of what a valid send signs. Whatever isn't refused has to be harmless.
#[test]
fn test_changed_sends_are_refused() -> anyhow::Result<()> {
    let mut test = Test::new()?;
    let mut ctx = SpendContext::new();
    let conditions = test.send(&mut ctx)?;
    let send = ctx.take();
    let root = ctx.alloc(&conditions)?;

    let mut paths = Vec::new();
    collect_paths(&ctx, root, &mut Vec::new(), &mut paths);
    assert!(paths.len() > 20);

    let mut accepted = 0;
    for path in paths {
        for change in ["nil", "one", "hash", "pair", "drop", "twice"] {
            let changed = replace(&mut ctx, root, &path, change)?;
            if ctx.tree_hash(changed) == ctx.tree_hash(root) {
                continue;
            }

            let puzzle = ctx.alloc(&clvm_quote!(changed))?;
            let spend = spend_custody_side(
                &mut ctx,
                &test.layout,
                Spend::new(puzzle, NodePtr::NIL),
                &[key(1).pk],
            )?;
            test.vault.spend(&mut ctx, &spend)?;
            let mut coin_spends = send.clone();
            coin_spends.extend(ctx.take());

            if test.check(SPEND, coin_spends).is_ok() {
                // Only the time that it expires at isn't fixed by a rule, and a memo or saying the
                // same thing twice changes nothing.
                let changed = Vec::<Condition>::from_clvm(&ctx, changed)?;
                for condition in &changed {
                    assert!(
                        conditions.contains(condition)
                            || matches!(condition, Condition::AssertBeforeSecondsAbsolute(_))
                            || matches!(condition, Condition::CreateCoin(coin)
                                if coin.puzzle_hash == test.vault.info.custody_hash.into()
                                    && coin.amount == 1),
                        "{path:?} {change}: {condition:?}"
                    );
                }
                assert!(changed.contains(&conditions[1]), "{path:?} {change}");
                accepted += 1;
            }
        }
    }

    assert!(accepted > 0);
    Ok(())
}

fn collect_paths(
    allocator: &Allocator,
    node: NodePtr,
    path: &mut Vec<bool>,
    paths: &mut Vec<Vec<bool>>,
) {
    paths.push(path.clone());

    if let SExp::Pair(first, rest) = allocator.sexp(node) {
        for (is_rest, next) in [(false, first), (true, rest)] {
            path.push(is_rest);
            collect_paths(allocator, next, path, paths);
            path.pop();
        }
    }
}

fn replace(
    allocator: &mut Allocator,
    node: NodePtr,
    path: &[bool],
    change: &str,
) -> anyhow::Result<NodePtr> {
    let pair = match allocator.sexp(node) {
        SExp::Pair(first, rest) => Some((first, rest)),
        SExp::Atom => None,
    };

    let Some((&is_rest, path)) = path.split_first() else {
        return Ok(match (change, pair) {
            ("one", _) => allocator.one(),
            ("hash", _) => allocator.new_atom(&[8; 32])?,
            ("pair", _) => allocator.new_pair(node, NodePtr::NIL)?,
            ("drop", Some((_, rest))) => rest,
            ("twice", Some((first, _))) => allocator.new_pair(first, node)?,
            _ => NodePtr::NIL,
        });
    };

    let (first, rest) = pair.expect("paths only go through pairs");

    Ok(if is_rest {
        let rest = replace(allocator, rest, path, change)?;
        allocator.new_pair(first, rest)?
    } else {
        let first = replace(allocator, first, path, change)?;
        allocator.new_pair(first, rest)?
    })
}

/// Another app can put more than one mojo into a vault of the original version, which only finishes
/// with one.
#[tokio::test]
async fn test_recover_an_original_vault_with_more_mojos() -> anyhow::Result<()> {
    let vault_config = VaultConfig {
        version: VaultVersion::Legacy,
        ..config(1, 2)
    };
    let mut test = Test::with(VaultLayout::Active(vault_config.clone()), 3)?;
    let mut ctx = SpendContext::new();
    let (spend, recovery) = spend_recovery_side(
        &mut ctx,
        &vault_config,
        config(3, 2),
        3,
        Conditions::new().assert_before_seconds_absolute(EXPIRES_AT),
        &[key(2).pk],
    )?;
    assert_eq!(recovery.amount, 1);
    test.vault.spend(&mut ctx, &spend)?;
    let start = VaultAction::StartRecovery {
        recovery: &recovery,
    };
    test.accept(start, ctx.take(), &[2]).await?;

    let mut test = Test::with(VaultLayout::Recovering(Box::new(recovery.clone())), 3)?;
    test.sim.pass_time(WAIT * 2);
    let spend = spend_finish_side(&mut ctx, &recovery)?;
    test.vault.spend(&mut ctx, &spend)?;
    let coin_spends = ctx.take();
    let other = VaultAction::FinishRecovery {
        target: &config(4, 2),
    };
    test.refuse(other, coin_spends.clone(), VaultSafetyError::WrongKeys);
    let finish = VaultAction::FinishRecovery {
        target: &recovery.target,
    };
    test.accept(finish, coin_spends, &[]).await?;
    Ok(())
}
