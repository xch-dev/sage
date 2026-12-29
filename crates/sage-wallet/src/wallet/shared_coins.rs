//! Coins that a vault can spend, but that somebody else can spend as well, such as ones that can
//! still be taken back.
//!
//! The vault approves what a coin does with a message to that coin, whichever way it ends up being
//! spent. So a transaction can't count on such a coin for anything but the coin itself. Instead of
//! using it directly, its whole value goes to the vault's own address first, and the coin that's
//! there is what the transaction uses. If the first one is spent in any other way, that coin doesn't
//! exist, and neither does the transaction.

use chia_wallet_sdk::{
    driver::{CatSpend, SingletonInfo, SpendableAsset},
    prelude::*,
};
use sage_database::{CoinKind, DeserializePrimitive, P2Puzzle};

use crate::{VaultSpender, WalletError};

use super::Wallet;

impl Wallet {
    /// Adds one of the wallet's coins to a transaction, or what replaces it if it's shared.
    pub(super) async fn add_to_spends(
        &self,
        spends: &mut Spends,
        asset: &SpendableAsset,
    ) -> Result<(), WalletError> {
        let asset = self
            .usable_asset(asset, spends.intermediate_puzzle_hash)
            .await?;

        match asset {
            SpendableAsset::MetadataSingleton(_) => {
                return Err(WalletError::UnsupportedMetadataSingleton);
            }
            SpendableAsset::Xch(coin) => spends.add(coin),
            SpendableAsset::Cat(cat) | SpendableAsset::RevokedCat(cat) => spends.add(cat),
            SpendableAsset::Did(did) => spends.add(did),
            SpendableAsset::Nft(nft) => spends.add(nft),
            SpendableAsset::Option(option) => spends.add(option),
        }

        Ok(())
    }

    /// The coin that a transaction can use, which is at the wallet's own address if this one is
    /// shared.
    pub(super) async fn usable_asset(
        &self,
        asset: &SpendableAsset,
        p2_puzzle_hash: Bytes32,
    ) -> Result<SpendableAsset, WalletError> {
        Ok(if self.is_shared_with_vault(asset).await? {
            moved_to(asset, p2_puzzle_hash)?
        } else {
            *asset
        })
    }

    /// Whether the wallet is a vault that isn't alone in being able to spend the coin.
    async fn is_shared_with_vault(&self, asset: &SpendableAsset) -> Result<bool, WalletError> {
        if self.kind.launcher_id().is_none() {
            return Ok(false);
        }

        Ok(!matches!(
            self.db.p2_puzzle(asset.p2_puzzle_hash()).await?,
            P2Puzzle::Vault { .. }
        ))
    }

    /// The coins of the wallet that a transaction starts from. Those are the ones that are on chain,
    /// rather than what replaces them.
    pub(crate) async fn source_coin_ids(
        &self,
        ctx: &mut SpendContext,
        spends: &Spends,
    ) -> Result<Vec<Bytes32>, WalletError> {
        let mut coin_ids = spends.non_settlement_coin_ids();

        for (asset, replacement) in self.replaced_coins(ctx, spends).await? {
            for coin_id in &mut coin_ids {
                if *coin_id == replacement.coin().coin_id() {
                    *coin_id = asset.coin().coin_id();
                }
            }
        }

        Ok(coin_ids)
    }

    /// The shared coins that something in the transaction replaces, along with what does.
    pub(super) async fn replaced_coins(
        &self,
        ctx: &mut SpendContext,
        spends: &Spends,
    ) -> Result<Vec<(SpendableAsset, SpendableAsset)>, WalletError> {
        if self.kind.launcher_id().is_none() {
            return Ok(Vec::new());
        }

        let mut replaced = Vec::new();

        for replacement in first_spends(spends)? {
            let parent_id = replacement.coin().parent_coin_info;

            // Once the parent is spent, this is a coin of its own.
            let is_unspent = self
                .db
                .coin_heights_by_ids(&[parent_id])
                .await?
                .get(&parent_id)
                .is_some_and(|heights| heights.spent_height.is_none());

            if !is_unspent || replacement.p2_puzzle_hash() != spends.intermediate_puzzle_hash {
                continue;
            }

            let Some(asset) = self.load_asset(ctx, parent_id).await? else {
                continue;
            };

            if self.is_shared_with_vault(&asset).await?
                && moved_to(&asset, spends.intermediate_puzzle_hash)?.coin() == replacement.coin()
            {
                replaced.push((asset, replacement));
            }
        }

        Ok(replaced)
    }

    /// Loads one of the wallet's coins, if there is one with this ID.
    pub(super) async fn load_asset(
        &self,
        ctx: &mut SpendContext,
        coin_id: Bytes32,
    ) -> Result<Option<SpendableAsset>, WalletError> {
        let Some(kind) = self.db.coin_kind(coin_id).await? else {
            return Ok(None);
        };

        Ok(Some(match kind {
            CoinKind::Xch => SpendableAsset::Xch(
                self.db
                    .xch_coin(coin_id)
                    .await?
                    .ok_or(WalletError::MissingXchCoin(coin_id))?,
            ),
            CoinKind::Cat => SpendableAsset::Cat(
                self.db
                    .cat_coin(coin_id)
                    .await?
                    .ok_or(WalletError::MissingCatCoin(coin_id))?,
            ),
            CoinKind::Did => SpendableAsset::Did(
                self.db
                    .did_coin(coin_id)
                    .await?
                    .ok_or(WalletError::MissingDidCoin(coin_id))?
                    .deserialize(ctx)?,
            ),
            CoinKind::Nft => SpendableAsset::Nft(
                self.db
                    .nft_coin(coin_id)
                    .await?
                    .ok_or(WalletError::MissingNftCoin(coin_id))?
                    .deserialize(ctx)?,
            ),
            CoinKind::Option => SpendableAsset::Option(
                self.db
                    .option_coin(coin_id)
                    .await?
                    .ok_or(WalletError::MissingOptionCoin(coin_id))?,
            ),
        }))
    }

    /// Spends a shared coin on its own, which creates what replaces it.
    pub(super) async fn move_shared_coin(
        &self,
        ctx: &mut SpendContext,
        asset: &SpendableAsset,
        replacement: &SpendableAsset,
        timestamp: u64,
        vault: Option<&mut VaultSpender>,
    ) -> Result<(), WalletError> {
        let p2_puzzle_hash = replacement.p2_puzzle_hash();
        let memos = if matches!(asset, SpendableAsset::Xch(_)) {
            Memos::None
        } else {
            ctx.hint(p2_puzzle_hash)?
        };
        let conditions = Conditions::new().create_coin(
            match replacement {
                // A DID's puzzle doesn't wrap the coins that it creates.
                SpendableAsset::Did(did) => did.info.inner_puzzle_hash().into(),
                _ => p2_puzzle_hash,
            },
            asset.coin().amount,
            memos,
        );

        let p2_puzzle = self.db.p2_puzzle(asset.p2_puzzle_hash()).await?;
        let spend = self
            .spend_p2_puzzle(ctx, &p2_puzzle, asset, timestamp, vault, conditions)
            .await?;

        match asset {
            SpendableAsset::MetadataSingleton(_) => {
                return Err(WalletError::UnsupportedMetadataSingleton);
            }
            SpendableAsset::Xch(coin) => ctx.spend(*coin, spend)?,
            SpendableAsset::Cat(cat) | SpendableAsset::RevokedCat(cat) => {
                Cat::spend_all(ctx, &[CatSpend::new(*cat, spend)])?;
            }
            SpendableAsset::Did(did) => {
                did.spend(ctx, spend)?;
            }
            SpendableAsset::Nft(nft) => {
                let _nft = nft.spend(ctx, spend)?;
            }
            SpendableAsset::Option(option) => {
                option.spend(ctx, spend)?;
            }
        }

        Ok(())
    }
}

/// Whoever issued a token may be able to take it back. The conditions that a transaction depends on
/// go to the first coin that can have any, so that shouldn't be one of those if it can be avoided.
pub(super) fn put_revocable_coins_last(spends: &mut Spends) {
    for cats in spends.cats.values_mut() {
        cats.items
            .sort_by_key(|item| item.asset.info.hidden_puzzle_hash.is_some());
    }

    spends.cats.sort_by_key(|_, cats| {
        cats.items
            .first()
            .is_some_and(|item| item.asset.info.hidden_puzzle_hash.is_some())
    });
}

/// The coin at the address that has all of what's in this one.
fn moved_to(
    asset: &SpendableAsset,
    p2_puzzle_hash: Bytes32,
) -> Result<SpendableAsset, WalletError> {
    let amount = asset.coin().amount;

    Ok(match asset {
        SpendableAsset::MetadataSingleton(_) => {
            return Err(WalletError::UnsupportedMetadataSingleton);
        }
        SpendableAsset::Xch(coin) => {
            SpendableAsset::Xch(Coin::new(coin.coin_id(), p2_puzzle_hash, amount))
        }
        SpendableAsset::Cat(cat) | SpendableAsset::RevokedCat(cat) => {
            SpendableAsset::Cat(cat.child(p2_puzzle_hash, amount))
        }
        SpendableAsset::Did(did) => {
            SpendableAsset::Did(did.child(p2_puzzle_hash, did.info.metadata, amount))
        }
        SpendableAsset::Nft(nft) => SpendableAsset::Nft(nft.child(
            p2_puzzle_hash,
            nft.info.current_owner,
            nft.info.metadata,
            amount,
        )),
        SpendableAsset::Option(option) => {
            SpendableAsset::Option(option.child(p2_puzzle_hash, amount))
        }
    })
}

/// What the transaction spends, without the later spends of the same singletons.
fn first_spends(spends: &Spends) -> Result<Vec<SpendableAsset>, WalletError> {
    // Spends assembled by the SDK can bypass add_to_spends. Never drop a
    // singleton from the list of coins checked for shared vault custody.
    if !spends.metadata_singletons.is_empty() {
        return Err(WalletError::UnsupportedMetadataSingleton);
    }

    let xch = spends.xch.items.iter();
    let cats = spends.cats.values().flat_map(|cats| &cats.items);
    let dids = spends.dids.values().filter_map(|did| did.lineage.first());
    let nfts = spends.nfts.values().filter_map(|nft| nft.lineage.first());
    let options = spends.options.values();
    let options = options.filter_map(|option| option.lineage.first());

    Ok(xch
        .map(|item| SpendableAsset::Xch(item.asset))
        .chain(cats.map(|item| SpendableAsset::Cat(item.asset)))
        .chain(dids.map(|item| SpendableAsset::Did(item.asset)))
        .chain(nfts.map(|item| SpendableAsset::Nft(item.asset)))
        .chain(options.map(|item| SpendableAsset::Option(item.asset)))
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn shared_coin_rejects_metadata_singleton_before_replacement() -> anyhow::Result<()> {
        let mut ctx = SpendContext::new();
        let eve = crate::test_metadata_singleton(&mut ctx)?;
        assert!(matches!(
            moved_to(
                &SpendableAsset::MetadataSingleton(eve),
                Bytes32::new([3; 32])
            ),
            Err(WalletError::UnsupportedMetadataSingleton)
        ));
        let mut spends = Spends::new(Bytes32::new([4; 32]));
        spends.add(eve);
        assert!(matches!(
            first_spends(&spends),
            Err(WalletError::UnsupportedMetadataSingleton)
        ));
        Ok(())
    }
}
