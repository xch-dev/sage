//! Offers that spend coins which a vault has set aside for them, instead of the vault itself. See
//! [`VaultOfferMode`](crate::VaultOfferMode) for when that's needed.

use std::{collections::HashMap, mem};

use chia_wallet_sdk::{
    chia::puzzle_types::{LineageProof, offer::SettlementPaymentsSolution},
    clvm_traits::{clvm_list, clvm_quote},
    clvm_utils::TreeHash,
    driver::{
        P2ConditionsOrSingleton, P2ConditionsOrSingletonVersion, SpendKind, SpendableAsset,
        coin_amount,
    },
    prelude::*,
};
use indexmap::IndexMap;
use rand::random;
use sage_database::DeserializePrimitive;

use crate::{
    ChildKind, Offered, PreSplitOffer, Requested, VAULT_RESERVED_NONCE, Wallet, WalletError,
    reserved_offer_nonce, sign_with_secret_keys, vault_p2_puzzle_hash, verify_vault_reserved,
};

use super::make_offer::{offer_actions, offer_requested_payments, update_offered_nfts};

/// A coin that's going to be reserved for an offer.
#[derive(Debug, Clone)]
struct ReservedCoin {
    p2: P2ConditionsOrSingleton,
    /// What the coin does when the offer is taken.
    conditions: Conditions,
    quoted_hash: TreeHash,
    amount: u64,
}

impl Wallet {
    /// Makes an offer out of coins that the vault first sets aside for it, in a transaction that
    /// pays `reserve_fee`. The offer can't be taken until that's confirmed, but it's signed already.
    ///
    /// Each coin can only do what it does in the offer, which includes checking that everything the
    /// offer asks for is paid. That also takes a signature by a key which is made up for the coin,
    /// and forgotten once the offer is signed. The coin's memos say what it can do, since the vault
    /// needs that to take the coin back, even if this device is lost. Without the signature, they
    /// aren't enough to take the offer.
    pub async fn make_reserved_offer(
        &self,
        offered: Offered,
        requested: Requested,
        expires_at: Option<u64>,
        reserve_fee: u64,
        agg_sig_constants: &AggSigConstants,
    ) -> Result<PreSplitOffer, WalletError> {
        let launcher_id = self.launcher_id()?;
        let address = vault_p2_puzzle_hash(launcher_id, VAULT_RESERVED_NONCE);
        let change_puzzle_hash = self.change_p2_puzzle_hash().await?;

        let mut ctx = SpendContext::new();
        let mut asset_info = AssetInfo::new();

        let (mut actions, royalties) = offer_actions(&mut ctx, &offered, &requested)?;

        // It isn't known yet which coins the offer spends, so the nonce can't be made from them like
        // it usually is. If it was the same in two offers, one payment could be used for both.
        let mut next_secret_key = random_secret_key();
        let requested_payments = offer_requested_payments(
            &mut ctx,
            &requested,
            reserved_offer_nonce(next_secret_key.public_key()),
            offered.p2_puzzle_hash.unwrap_or(change_puzzle_hash),
            &mut asset_info,
        )?;

        // What the coins do doesn't depend on their ids, so stand-ins are enough to find out.
        let mut stand_ins = self.stand_in_spends(&mut ctx, &offered, &actions).await?;
        update_offered_nfts(&stand_ins, &requested, &asset_info, &mut actions)?;

        let mut royalty_info = AssetInfo::new();

        for cats in stand_ins.cats.values() {
            for cat in &cats.items {
                royalty_info.insert_cat(
                    cat.asset.info.asset_id,
                    CatAssetInfo::new(cat.asset.info.hidden_puzzle_hash),
                )?;
            }
        }

        // Nothing ties the coins together, so each of them has to check everything.
        let mut shared = Conditions::new()
            .extend(requested_payments.assertions(&mut ctx, &asset_info)?)
            .extend(royalties.assertions(&mut ctx, &royalty_info)?);

        if let Some(expires_at) = expires_at {
            shared = shared.assert_before_seconds_absolute(expires_at);
        }

        let deltas = stand_ins.apply(&mut ctx, &actions)?;
        let stand_ins = stand_ins.prepare(&mut ctx, &deltas, Relation::None)?;

        let mut coins = IndexMap::new();
        let mut secret_keys = HashMap::new();

        for (asset, kind) in stand_ins.unspent() {
            let SpendKind::Conditions(spend) = kind else {
                continue;
            };

            let id = asset_id(&asset)?;
            let secret_key = mem::replace(&mut next_secret_key, random_secret_key());

            let conditions = spend
                .finish()
                .extend(shared.clone())
                .agg_sig_me(secret_key.public_key(), Bytes::default());
            let quoted = ctx.alloc(&clvm_quote!(&conditions))?;
            let quoted_hash = ctx.tree_hash(quoted);

            let coin = ReservedCoin {
                p2: P2ConditionsOrSingleton::from_quoted_conditions_hash(
                    launcher_id,
                    VAULT_RESERVED_NONCE as usize,
                    quoted_hash.into(),
                    P2ConditionsOrSingletonVersion::FixedPuzzleMember,
                ),
                conditions,
                quoted_hash,
                amount: asset.coin().amount,
            };

            // There would only be another one if the coin had to be split first.
            if coins.insert(id, coin).is_some() {
                return Err(WalletError::UnsupportedReservedOffer);
            }

            secret_keys.insert(id, secret_key);
        }

        let mut reserve_actions = vec![Action::fee(reserve_fee)];

        for (&id, coin) in &coins {
            let memos = ctx.memos(&clvm_list!(address, &coin.conditions))?;
            reserve_actions.push(Action::send(
                id,
                coin.p2.tree_hash().into(),
                coin.amount,
                memos,
            ));
        }

        let mut spends = self
            .prepare_spends(
                &mut ctx,
                offered.selected_coin_ids.clone(),
                &reserve_actions,
            )
            .await?;
        let deltas = spends.apply(&mut ctx, &reserve_actions)?;
        let outputs = self.complete_spends(&mut ctx, &deltas, spends).await?;
        let reserve_coin_spends = ctx.take();
        self.check_reserved_coins(launcher_id, &reserve_coin_spends, coins.len())
            .await?;

        // Now that the coins are known, the offer can be made.
        let mut spends = Spends::new(change_puzzle_hash);

        for (id, coin) in &coins {
            add_reserved_coin(&mut spends, &outputs, *id, coin)?;
        }

        let deltas = spends.apply(&mut ctx, &actions)?;
        let spends = spends.prepare(&mut ctx, &deltas, Relation::None)?;
        let mut coin_spends = HashMap::new();

        for (asset, kind) in spends.unspent() {
            let spend = match kind {
                SpendKind::Conditions(spend) => {
                    let id = asset_id(&asset)?;
                    let (Some(coin), Some(secret_key)) = (coins.get(&id), secret_keys.get(&id))
                    else {
                        return Err(WalletError::UnsupportedReservedOffer);
                    };

                    let conditions = spend
                        .finish()
                        .extend(shared.clone())
                        .agg_sig_me(secret_key.public_key(), Bytes::default());
                    let quoted = ctx.alloc(&clvm_quote!(&conditions))?;

                    // The coin can't do anything else, so if this isn't what it was made for, the
                    // offer could never be taken.
                    if ctx.tree_hash(quoted) != coin.quoted_hash {
                        return Err(WalletError::UnsupportedReservedOffer);
                    }

                    coin.p2
                        .fixed_spend(&mut ctx, Spend::new(quoted, NodePtr::NIL))?
                }
                SpendKind::Settlement(spend) => SettlementLayer
                    .construct_spend(&mut ctx, SettlementPaymentsSolution::new(spend.finish()))?,
            };

            coin_spends.insert(asset.coin().coin_id(), spend);
        }

        spends.spend(&mut ctx, coin_spends)?;

        let secret_keys: Vec<SecretKey> = secret_keys.into_values().collect();
        let signed = sign_with_secret_keys(ctx.take(), agg_sig_constants, &secret_keys)?;
        let offer =
            Offer::from_input_spend_bundle(&mut ctx, signed, requested_payments, asset_info)?;

        Ok(PreSplitOffer {
            offer: offer.to_spend_bundle(&mut ctx)?,
            split_coin_spends: Some(reserve_coin_spends),
        })
    }

    /// Makes sure that the coins will be recognized as the vault's own once they're on chain. If they
    /// weren't, there would be no way to take them back.
    async fn check_reserved_coins(
        &self,
        launcher_id: Bytes32,
        coin_spends: &[CoinSpend],
        expected: usize,
    ) -> Result<(), WalletError> {
        let mut found = 0;

        for spend in coin_spends {
            for (_, kind) in
                ChildKind::parse_children(spend.coin, &spend.puzzle_reveal, &spend.solution)?
            {
                if let ChildKind::VaultReserved {
                    p2_puzzle_hash,
                    fixed_conditions,
                    authorizing_puzzle_hash: Some(authorizing_puzzle_hash),
                    ..
                } = kind
                    && self
                        .db
                        .is_custody_p2_puzzle_hash(authorizing_puzzle_hash)
                        .await?
                    && verify_vault_reserved(launcher_id, p2_puzzle_hash, &fixed_conditions)?
                        .is_some()
                {
                    found += 1;
                }
            }
        }

        if found == expected {
            Ok(())
        } else {
            Err(WalletError::UnsupportedReservedOffer)
        }
    }

    /// Spends of coins like the ones that will be reserved, with the exact amounts.
    async fn stand_in_spends(
        &self,
        ctx: &mut SpendContext,
        offered: &Offered,
        actions: &[Action],
    ) -> Result<Spends, WalletError> {
        let deltas = Deltas::from_actions(actions);
        let amount = |id: &Id| coin_amount(deltas.get(id).map_or(0, |delta| delta.output));
        let mut spends = Spends::new(self.change_p2_puzzle_hash().await?);

        // This includes the fee, so there may be a coin even if no XCH is offered.
        let xch = amount(&Id::Xch)?;

        if xch > 0 {
            spends.add(Coin::new(Bytes32::default(), Bytes32::default(), xch));
        }

        for &asset_id in offered.cats.keys() {
            let hidden_puzzle_hash = self
                .db
                .asset(asset_id)
                .await?
                .ok_or(WalletError::MissingAsset(asset_id))?
                .hidden_puzzle_hash;
            let info = CatInfo::new(asset_id, hidden_puzzle_hash, Bytes32::default());

            spends.add(Cat::new(
                Coin::new(
                    Bytes32::default(),
                    info.puzzle_hash().into(),
                    amount(&Id::Existing(asset_id))?,
                ),
                Some(LineageProof {
                    parent_parent_coin_info: Bytes32::default(),
                    parent_inner_puzzle_hash: Bytes32::default(),
                    parent_amount: 0,
                }),
                info,
            ));
        }

        for &launcher_id in &offered.nfts {
            let nft = self
                .db
                .nft(launcher_id)
                .await?
                .ok_or(WalletError::MissingNft(launcher_id))?;
            spends.add(nft.deserialize(ctx)?);
        }

        for &launcher_id in &offered.options {
            let option = self
                .db
                .option(launcher_id)
                .await?
                .ok_or(WalletError::MissingOption(launcher_id))?;
            spends.add(option);
        }

        Ok(spends)
    }
}

/// Finds the coin among what the vault's transaction creates.
fn add_reserved_coin(
    spends: &mut Spends,
    outputs: &Outputs,
    id: Id,
    reserved: &ReservedCoin,
) -> Result<(), WalletError> {
    let p2_puzzle_hash: Bytes32 = reserved.p2.tree_hash().into();

    if id == Id::Xch {
        let coin = outputs
            .xch
            .iter()
            .find(|coin| coin.puzzle_hash == p2_puzzle_hash && coin.amount == reserved.amount)
            .ok_or(WalletError::MissingPreSplitCoin)?;
        spends.add(*coin);
    } else if let Some(cats) = outputs.cats.get(&id) {
        let cat = cats
            .iter()
            .find(|cat| {
                cat.info.p2_puzzle_hash == p2_puzzle_hash && cat.coin.amount == reserved.amount
            })
            .ok_or(WalletError::MissingPreSplitCoin)?;
        spends.add(*cat);
    } else if let Some(nft) = outputs
        .nfts
        .get(&id)
        .filter(|nft| nft.info.p2_puzzle_hash == p2_puzzle_hash)
    {
        spends.add(*nft);
    } else if let Some(option) = outputs
        .options
        .get(&id)
        .filter(|option| option.info.p2_puzzle_hash == p2_puzzle_hash)
    {
        spends.add(*option);
    } else {
        return Err(WalletError::MissingPreSplitCoin);
    }

    Ok(())
}

fn asset_id(asset: &SpendableAsset) -> Result<Id, WalletError> {
    Ok(match asset {
        SpendableAsset::Xch(_) => Id::Xch,
        SpendableAsset::Cat(cat) => Id::Existing(cat.info.asset_id),
        SpendableAsset::Nft(nft) => Id::Existing(nft.info.launcher_id),
        SpendableAsset::Option(option) => Id::Existing(option.info.launcher_id),
        SpendableAsset::Did(_)
        | SpendableAsset::RevokedCat(_)
        | SpendableAsset::MetadataSingleton(_) => {
            return Err(WalletError::UnsupportedReservedOffer);
        }
    })
}

fn random_secret_key() -> SecretKey {
    SecretKey::from_seed(&random::<[u8; 32]>())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reserved_offer_rejects_metadata_singleton() -> anyhow::Result<()> {
        let mut ctx = SpendContext::new();
        let eve = crate::test_metadata_singleton(&mut ctx)?;
        assert!(matches!(
            asset_id(&SpendableAsset::MetadataSingleton(eve)),
            Err(WalletError::UnsupportedReservedOffer)
        ));
        Ok(())
    }
}
