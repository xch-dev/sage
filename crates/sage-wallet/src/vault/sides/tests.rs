use chia_wallet_sdk::{
    chia::puzzle_types::Memos,
    clvmr::NodePtr,
    driver::{MipsSpend, Vault, VaultVersion},
    prelude::*,
    test::{BlsPair, Simulator, sign_transaction},
};
use sage_database::{VaultConfig, VaultLayout, VaultMember, VaultRecoveryConfig, VaultSigners};

use crate::{
    WalletError, build_vault, spend_everyday_side, spend_finish_side, spend_recovery_side,
    vault_layout_hashes,
};

const WAIT: u64 = 1000;

fn mint(sim: &mut Simulator, layout: &VaultLayout) -> anyhow::Result<Vault> {
    let mut ctx = SpendContext::new();
    let payer = sim.bls(1);
    let (conditions, vault) = Launcher::new(payer.coin.coin_id(), 1).mint_vault(
        &mut ctx,
        vault_layout_hashes(layout)?.inner_puzzle_hash,
        (),
    )?;
    StandardLayer::new(payer.pk).spend(&mut ctx, payer.coin, conditions)?;
    sim.spend_coins(ctx.take(), &[payer.sk])?;
    Ok(vault)
}

fn spend(
    sim: &mut Simulator,
    mut ctx: SpendContext,
    vault: &Vault,
    spend: &MipsSpend,
    keys: &[SecretKey],
) -> anyhow::Result<()> {
    vault.spend(&mut ctx, spend)?;
    let coin_spends = ctx.take();
    let signature = sign_transaction(&coin_spends, keys)?;
    sim.new_transaction(SpendBundle::new(coin_spends, signature))?;
    Ok(())
}

fn target() -> VaultConfig {
    VaultConfig::new(BlsPair::new(3).pk, BlsPair::new(2).pk, WAIT)
}

/// A vault that's being recovered, by a recovery that Sage didn't start.
fn recovering(is_sealed: bool, version: VaultVersion) -> VaultRecoveryConfig {
    let config = VaultConfig::new(BlsPair::new(1).pk, BlsPair::new(2).pk, WAIT);

    VaultRecoveryConfig {
        everyday: config.everyday,
        wait: WAIT,
        version,
        target: target(),
        amount: 1,
        is_sealed,
    }
}

/// Finishes a recovery with something else added to it.
fn finish_with(
    sim: &mut Simulator,
    vault: &Vault,
    recovery: &VaultRecoveryConfig,
    extra: Conditions,
) -> anyhow::Result<()> {
    let mut ctx = SpendContext::new();
    let mut finish = spend_finish_side(&mut ctx, recovery)?;
    finish.delegated = ctx.delegated_spend(extra)?;
    spend(sim, ctx, vault, &finish, &[])
}

#[test]
fn test_finish_waits_and_needs_no_signature() -> anyhow::Result<()> {
    for version in [VaultVersion::Legacy, VaultVersion::ForceSingletonRecreation] {
        for is_sealed in [true, false] {
            let mut sim = Simulator::new();
            let recovery = recovering(is_sealed, version);
            let vault = mint(
                &mut sim,
                &VaultLayout::Recovering(Box::new(recovery.clone())),
            )?;

            sim.pass_time(WAIT / 2);
            let mut ctx = SpendContext::new();
            let finish = spend_finish_side(&mut ctx, &recovery)?;
            assert!(spend(&mut sim, ctx, &vault, &finish, &[]).is_err());

            sim.pass_time(WAIT);
            let mut ctx = SpendContext::new();
            let finish = spend_finish_side(&mut ctx, &recovery)?;
            spend(&mut sim, ctx, &vault, &finish, &[])?;

            let target = vault_layout_hashes(&VaultLayout::Active(target()))?.inner_puzzle_hash;
            let child = vault.child(target, 1).coin;
            assert!(sim.coin_state(child.coin_id()).is_some());
        }
    }

    Ok(())
}

#[test]
fn test_nothing_can_be_added_to_a_sealed_finish() -> anyhow::Result<()> {
    let mut sim = Simulator::new();
    let recovery = recovering(true, VaultVersion::ForceSingletonRecreation);
    let vault = mint(
        &mut sim,
        &VaultLayout::Recovering(Box::new(recovery.clone())),
    )?;
    sim.pass_time(WAIT * 2);

    for extra in [
        Conditions::new(),
        Conditions::new().create_coin(Bytes32::default(), 0, Memos::None),
        Conditions::new().send_message(0x17, Bytes::from(b"anything".to_vec()), vec![NodePtr::NIL]),
        Conditions::new().create_coin_announcement(Bytes::from(b"anything".to_vec())),
        Conditions::new().reserve_fee(0),
    ] {
        assert!(finish_with(&mut sim, &vault, &recovery, extra).is_err());
    }

    // The wait can't be avoided by taking it out of what was planned either.
    let mut ctx = SpendContext::new();
    let shorter = VaultRecoveryConfig {
        wait: 1,
        ..recovery.clone()
    };
    let finish = spend_finish_side(&mut ctx, &shorter)?;
    assert!(spend(&mut sim, ctx, &vault, &finish, &[]).is_err());

    // It's still possible to finish as planned.
    let mut ctx = SpendContext::new();
    let finish = spend_finish_side(&mut ctx, &recovery)?;
    spend(&mut sim, ctx, &vault, &finish, &[])?;

    Ok(())
}

#[test]
fn test_recovery_can_only_lead_to_the_recovery_state() -> anyhow::Result<()> {
    let mut sim = Simulator::new();
    let config = VaultConfig::new(BlsPair::new(1).pk, BlsPair::new(2).pk, WAIT);
    let vault = mint(&mut sim, &VaultLayout::Active(config.clone()))?;
    let recovery_key = BlsPair::new(2);

    let state = |ctx: &mut SpendContext| -> anyhow::Result<(MipsSpend, Bytes32)> {
        let (spend, recovery) = spend_recovery_side(
            ctx,
            &config,
            target(),
            1,
            Conditions::new(),
            &[recovery_key.pk],
        )?;
        let layout = VaultLayout::Recovering(Box::new(recovery));
        Ok((
            spend,
            vault_layout_hashes(&layout)?.inner_puzzle_hash.into(),
        ))
    };

    let elsewhere: Bytes32 = vault_layout_hashes(&VaultLayout::Active(target()))?
        .inner_puzzle_hash
        .into();

    // The recovery key can't skip the wait, change the amount, take coins or authorize anything.
    for index in 0..4 {
        let mut ctx = SpendContext::new();
        let (mut start, next) = state(&mut ctx)?;
        let conditions = Conditions::new().assert_my_amount(1);
        let conditions = match index {
            0 => conditions.create_coin(elsewhere, 1, Memos::None),
            1 => conditions.create_coin(next, 3, Memos::None),
            2 => conditions.create_coin(next, 1, Memos::None).create_coin(
                Bytes32::default(),
                0,
                Memos::None,
            ),
            _ => conditions.create_coin(next, 1, Memos::None).send_message(
                0x17,
                Bytes::from(b"anything".to_vec()),
                vec![ctx.alloc(&vault.coin.coin_id())?],
            ),
        };
        start.delegated = ctx.delegated_spend(conditions)?;
        let keys = [recovery_key.sk.clone()];
        assert!(
            spend(&mut sim, ctx, &vault, &start, &keys).is_err(),
            "{index}"
        );
    }

    let mut ctx = SpendContext::new();
    let (start, next) = state(&mut ctx)?;
    spend(&mut sim, ctx, &vault, &start, &[recovery_key.sk])?;
    let child = vault.child(next.into(), 1).coin;
    assert!(sim.coin_state(child.coin_id()).is_some());

    Ok(())
}

#[test]
fn test_recovery_start_expires() -> anyhow::Result<()> {
    let mut sim = Simulator::new();
    let config = VaultConfig::new(BlsPair::new(1).pk, BlsPair::new(2).pk, WAIT);
    let vault = mint(&mut sim, &VaultLayout::Active(config.clone()))?;
    let key = BlsPair::new(2);
    let expires_at = sim.next_timestamp() + 100;

    let mut ctx = SpendContext::new();
    let (start, _) = spend_recovery_side(
        &mut ctx,
        &config,
        target(),
        1,
        Conditions::new().assert_before_seconds_absolute(expires_at),
        &[key.pk],
    )?;
    sim.pass_time(200);
    assert!(spend(&mut sim, ctx, &vault, &start, &[key.sk]).is_err());

    Ok(())
}

#[test]
fn test_several_keys_on_each_side() -> anyhow::Result<()> {
    let everyday = BlsPair::range_vec(3);
    let recovery = [BlsPair::new(10), BlsPair::new(11), BlsPair::new(12)];

    for (threshold, puzzle_signed) in [(1, true), (2, true), (2, false), (3, false)] {
        let mut sim = Simulator::new();
        let member = |pair: &BlsPair, puzzle_signed| VaultMember::Bls {
            public_key: pair.pk,
            puzzle_signed,
        };
        let config = VaultConfig {
            everyday: VaultSigners::new(
                everyday
                    .iter()
                    .map(|pair| member(pair, puzzle_signed))
                    .collect(),
                threshold,
            ),
            recovery: VaultSigners::new(
                recovery.iter().map(|pair| member(pair, false)).collect(),
                threshold,
            ),
            wait: WAIT,
            version: VaultVersion::ForceSingletonRecreation,
        };
        let layout = VaultLayout::Active(config.clone());
        let vault = mint(&mut sim, &layout)?;
        let conditions =
            Conditions::new().create_coin(vault.info.custody_hash.into(), 1, Memos::None);

        // The last keys are used, so that it doesn't depend on the order.
        let keys = &everyday[3 - threshold..];
        let public_keys: Vec<PublicKey> = keys.iter().map(|pair| pair.pk).collect();
        let secret_keys: Vec<SecretKey> = keys.iter().map(|pair| pair.sk.clone()).collect();

        let mut ctx = SpendContext::new();
        let delegated = ctx.delegated_spend(conditions.clone())?;
        assert!(matches!(
            spend_everyday_side(&mut ctx, &layout, delegated, &public_keys[1..]),
            Err(WalletError::ViewOnlyVault)
        ));
        let touch = spend_everyday_side(&mut ctx, &layout, delegated, &public_keys)?;
        spend(&mut sim, ctx, &vault, &touch, &secret_keys)?;
        let vault = vault.child(vault.info.custody_hash, 1);

        let keys = &recovery[3 - threshold..];
        let public_keys: Vec<PublicKey> = keys.iter().map(|pair| pair.pk).collect();
        let secret_keys: Vec<SecretKey> = keys.iter().map(|pair| pair.sk.clone()).collect();

        let mut ctx = SpendContext::new();
        assert!(matches!(
            spend_recovery_side(
                &mut ctx,
                &config,
                target(),
                1,
                Conditions::new(),
                &public_keys[1..]
            ),
            Err(WalletError::ViewOnlyVault)
        ));
        let (start, started) = spend_recovery_side(
            &mut ctx,
            &config,
            target(),
            1,
            Conditions::new(),
            &public_keys,
        )?;
        spend(&mut sim, ctx, &vault, &start, &secret_keys)?;

        // The everyday keys can still stop it.
        let layout = VaultLayout::Recovering(Box::new(started));
        let vault = vault.child(vault_layout_hashes(&layout)?.inner_puzzle_hash, 1);
        let keys = &everyday[..threshold];
        let public_keys: Vec<PublicKey> = keys.iter().map(|pair| pair.pk).collect();
        let secret_keys: Vec<SecretKey> = keys.iter().map(|pair| pair.sk.clone()).collect();

        let mut ctx = SpendContext::new();
        let built = build_vault(&mut ctx, &config)?;
        let delegated = ctx.delegated_spend(Conditions::new().create_coin(
            built.hashes.inner_puzzle_hash.into(),
            1,
            Memos::Some(built.memos),
        ))?;
        let stop = spend_everyday_side(&mut ctx, &layout, delegated, &public_keys)?;
        spend(&mut sim, ctx, &vault, &stop, &secret_keys)?;
    }

    Ok(())
}
