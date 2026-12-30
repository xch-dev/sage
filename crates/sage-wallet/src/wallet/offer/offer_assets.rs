use std::time::Duration;

use chia_wallet_sdk::prelude::*;
use sage_database::{NftOfferInfo, OptionOfferInfo};
use tokio::time::sleep;

use crate::{
    ChildKind, PuzzleContext, Wallet, WalletError, WalletPeer, fetch_minter_hash, fetch_option,
    insert_nft, insert_option,
};

impl Wallet {
    pub async fn fetch_offer_cat_hidden_puzzle_hash(
        &self,
        asset_id: Bytes32,
    ) -> Result<Option<Bytes32>, WalletError> {
        Ok(self
            .db
            .asset(asset_id)
            .await?
            .and_then(|asset| asset.hidden_puzzle_hash))
    }

    pub async fn fetch_offer_nft_info(
        &self,
        peer: Option<&WalletPeer>,
        launcher_id: Bytes32,
    ) -> Result<Option<NftOfferInfo>, WalletError> {
        let Some(peer) = peer else {
            if let Some(row) = self.db.offer_nft_info(launcher_id).await? {
                return Ok(Some(row));
            }

            return Ok(None);
        };

        let minter_hash = fetch_minter_hash(peer, self.genesis_challenge, launcher_id).await?;

        let Some((coin, ChildKind::Nft { info, metadata, .. })) =
            self.offer_singleton(peer, launcher_id).await?
        else {
            return Ok(None);
        };
        let offer_details = NftOfferInfo {
            metadata: info.metadata.clone(),
            metadata_updater_puzzle_hash: info.metadata_updater_puzzle_hash,
            royalty_puzzle_hash: info.royalty_puzzle_hash,
            royalty_basis_points: info.royalty_basis_points,
        };

        let mut tx = self.db.tx().await?;

        insert_nft(
            &mut tx,
            CoinState::new(coin, None, None),
            None,
            info,
            metadata,
            PuzzleContext::Nft { minter_hash },
        )
        .await?;

        tx.commit().await?;

        Ok(Some(offer_details))
    }

    pub async fn fetch_offer_option_info(
        &self,
        peer: Option<&WalletPeer>,
        launcher_id: Bytes32,
    ) -> Result<Option<OptionOfferInfo>, WalletError> {
        let Some(peer) = peer else {
            if let Some(row) = self.db.offer_option_info(launcher_id).await? {
                return Ok(Some(row));
            }

            return Ok(None);
        };

        let Some((coin, ChildKind::Option { info, .. })) =
            self.offer_singleton(peer, launcher_id).await?
        else {
            return Ok(None);
        };

        let Some(context) = fetch_option(peer, self.genesis_challenge, &info).await? else {
            return Ok(None);
        };

        let mut tx = self.db.tx().await?;

        let is_inserted = insert_option(
            &mut tx,
            CoinState::new(coin, None, None),
            None,
            info,
            context,
        )
        .await?;

        tx.commit().await?;

        if !is_inserted {
            return Ok(None);
        }

        let offer_details = Some(OptionOfferInfo {
            underlying_coin_hash: info.underlying_coin_id,
            underlying_delegated_puzzle_hash: info.underlying_delegated_puzzle_hash,
        });

        Ok(offer_details)
    }

    /// Follow the launcher to the live coin, using the same historical
    /// execution rules and output checks as wallet sync.
    async fn offer_singleton(
        &self,
        peer: &WalletPeer,
        launcher_id: Bytes32,
    ) -> Result<Option<(Coin, ChildKind)>, WalletError> {
        let mut current_id = launcher_id;
        let mut parent = None;
        while let Some(child) = peer.try_fetch_singleton_child(current_id).await? {
            if let Some(height) = child.spent_height {
                parent = Some((child.coin, height));
                current_id = child.coin.coin_id();
                sleep(Duration::from_secs(1)).await;
                continue;
            }
            let Some((coin, height)) = parent else {
                return Ok(None);
            };
            let (puzzle, solution) = peer.fetch_puzzle_solution(current_id, height).await?;
            let flags = peer
                .replay_flags(
                    self.genesis_challenge,
                    (!peer.is_pending_spend(current_id)).then_some(height),
                )
                .await?;
            let Ok(kind) =
                ChildKind::from_parent_with_flags(coin, &puzzle, &solution, child.coin, flags)
            else {
                return Ok(None);
            };
            let kind = kind.without_purpose();
            let id = match &kind {
                ChildKind::Nft { info, .. } => info.launcher_id,
                ChildKind::Option { info, .. } => info.launcher_id,
                _ => return Ok(None),
            };
            return Ok((id == launcher_id).then_some((child.coin, kind)));
        }
        Ok(None)
    }
}
