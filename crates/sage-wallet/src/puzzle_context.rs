use std::time::Duration;

use chia_wallet_sdk::{
    chia::puzzle_types::{
        nft::{NftOwnershipLayerSolution, NftStateLayerSolution},
        singleton::{LauncherSolution, SingletonSolution},
    },
    driver::SingletonLayer,
    prelude::*,
    puzzles::SINGLETON_LAUNCHER_HASH,
    types::run_puzzle_with_flags,
};
use tokio::time::sleep;
use tracing::warn;

use crate::{ChildKind, WalletError, WalletPeer};

#[allow(clippy::large_enum_variant)]
#[derive(Debug, Default, Clone)]
pub enum PuzzleContext {
    #[default]
    None,
    Nft {
        minter_hash: Option<Bytes32>,
    },
    Option(OptionContext),
}

impl PuzzleContext {
    pub async fn fetch(
        peer: &WalletPeer,
        genesis_challenge: Bytes32,
        kind: &ChildKind,
    ) -> Result<Self, WalletError> {
        match kind.asset() {
            ChildKind::Nft { info, .. } => {
                let minter_hash =
                    fetch_minter_hash(peer, genesis_challenge, info.launcher_id).await?;

                Ok(Self::Nft { minter_hash })
            }
            ChildKind::Option { info, .. } => {
                let Some(context) = fetch_option(peer, genesis_challenge, info).await? else {
                    return Ok(Self::None);
                };

                Ok(Self::Option(context))
            }
            _ => Ok(Self::None),
        }
    }
}

pub async fn fetch_minter_hash(
    peer: &WalletPeer,
    genesis_challenge: Bytes32,
    launcher_id: Bytes32,
) -> Result<Option<Bytes32>, WalletError> {
    let mut minter_hash = None::<Bytes32>;
    let mut parent_id = launcher_id;

    for _ in 0..5 {
        let is_pending = peer.is_pending_spend(parent_id);

        let Some(parent_spend) = peer
            .fetch_optional_coin_spend(parent_id, genesis_challenge)
            .await?
        else {
            break;
        };

        let mut allocator = Allocator::new();

        let puzzle_reveal = parent_spend.puzzle_reveal.to_clvm(&mut allocator)?;
        let puzzle = Puzzle::parse(&allocator, puzzle_reveal);

        if let Some(singleton) = SingletonLayer::<Puzzle>::parse_puzzle(&allocator, puzzle)
            .ok()
            .flatten()
        {
            minter_hash = Some(singleton.launcher_id);
            break;
        }

        parent_id = parent_spend.coin.parent_coin_info;

        // Coins from our own pending transaction are already known locally, so there's
        // no propagation delay to wait out before looking up their parent in turn.
        if !is_pending {
            sleep(Duration::from_secs(1)).await;
        }
    }

    if minter_hash.is_none()
        && let Some(child) = peer.try_fetch_singleton_child(launcher_id).await?
        && let Some(spent_height) = child.spent_height
    {
        let coin_spend = {
            let (puzzle_reveal, solution) = peer
                .fetch_puzzle_solution(child.coin.coin_id(), spent_height)
                .await?;
            CoinSpend::new(child.coin, puzzle_reveal, solution)
        };

        let mut allocator = Allocator::new();

        let puzzle_reveal = coin_spend.puzzle_reveal.to_clvm(&mut allocator)?;
        let solution = coin_spend.solution.to_clvm(&mut allocator)?;
        let puzzle = Puzzle::parse(&allocator, puzzle_reveal);

        if let Some((_nft_info, p2_puzzle)) = NftInfo::parse(&allocator, puzzle).ok().flatten()
            && let Ok(solution) = SingletonSolution::<
                NftStateLayerSolution<NftOwnershipLayerSolution<NodePtr>>,
            >::from_clvm(&allocator, solution)
        {
            let p2_solution = solution.inner_solution.inner_solution.inner_solution;

            let height = (!peer.is_pending_spend(child.coin.coin_id())).then_some(spent_height);
            let flags = peer.replay_flags(genesis_challenge, height).await?;
            if let Ok(result) = run_puzzle_with_flags(
                &mut allocator,
                p2_puzzle.ptr(),
                p2_solution,
                MAINNET_CONSTANTS.max_block_cost_clvm,
                flags,
            ) && let Ok(conditions) = Conditions::<NodePtr>::from_clvm(&allocator, result.1)
            {
                minter_hash = conditions.into_iter().find_map(|cond| match cond {
                    Condition::TransferNft(transfer) => transfer.launcher_id,
                    _ => None,
                });
            }
        }
    }

    Ok(minter_hash)
}

#[derive(Debug, Clone)]
pub struct OptionContext {
    pub underlying_parent: Coin,
    pub underlying: CoinState,
    pub underlying_kind: ChildKind,
    pub metadata: OptionMetadata,
    pub creator_puzzle_hash: Bytes32,
}

/// Looks up what an option holds, or returns `None` if it isn't a valid one. An option can't exist
/// without its launcher and first coin, so it's an error if the peer doesn't have them (yet).
pub async fn fetch_option(
    peer: &WalletPeer,
    genesis_challenge: Bytes32,
    info: &OptionInfo,
) -> Result<Option<OptionContext>, WalletError> {
    let launcher = peer
        .fetch_coin_spend(info.launcher_id, genesis_challenge)
        .await?;

    let mut allocator = Allocator::new();

    let solution = launcher.solution.to_clvm(&mut allocator)?;

    if launcher.coin.puzzle_hash != SINGLETON_LAUNCHER_HASH.into() {
        return Ok(None);
    }

    let Ok(launcher_solution) = LauncherSolution::<OptionMetadata>::from_clvm(&allocator, solution)
    else {
        return Ok(None);
    };

    let metadata = launcher_solution.key_value_list;

    // The database can't store a later expiration than this, so it's not a supported option.
    if i64::try_from(metadata.expiration_seconds).is_err() {
        return Ok(None);
    }

    // It has to have been this option from the start.
    let eve = Coin::new(
        info.launcher_id,
        launcher_solution.singleton_puzzle_hash,
        launcher_solution.amount,
    );

    let eve_spend = peer
        .fetch_coin_spend(eve.coin_id(), genesis_challenge)
        .await?;

    let eve_puzzle = eve_spend.puzzle_reveal.to_clvm(&mut allocator)?;
    let eve_puzzle = Puzzle::parse(&allocator, eve_puzzle);

    let Ok(Some((eve_info, _))) = OptionInfo::parse(&allocator, eve_puzzle) else {
        return Ok(None);
    };

    if eve_info.launcher_id != info.launcher_id
        || eve_info.underlying_coin_id != info.underlying_coin_id
        || eve_info.underlying_delegated_puzzle_hash != info.underlying_delegated_puzzle_hash
    {
        return Ok(None);
    }

    let (launcher_parent, height) = peer
        .fetch_coin_spend_with_height(launcher.coin.parent_coin_info, genesis_challenge)
        .await?;

    let launcher_parent_puzzle = launcher_parent.puzzle_reveal.to_clvm(&mut allocator)?;
    let launcher_parent_solution = launcher_parent.solution.to_clvm(&mut allocator)?;
    let output = run_puzzle_with_flags(
        &mut allocator,
        launcher_parent_puzzle,
        launcher_parent_solution,
        MAINNET_CONSTANTS.max_block_cost_clvm,
        peer.replay_flags(genesis_challenge, height).await?,
    )?
    .1;
    let conditions = Vec::<Condition>::from_clvm(&allocator, output)?;

    let Some(CreateCoin {
        memos: Memos::Some(memos),
        ..
    }) = conditions
        .into_iter()
        .filter_map(Condition::into_create_coin)
        .find(|cc| {
            cc.puzzle_hash == SINGLETON_LAUNCHER_HASH.into() && cc.amount == launcher.coin.amount
        })
    else {
        return Ok(None);
    };

    let Ok((hint, _)) = <(Bytes32, NodePtr)>::from_clvm(&allocator, memos) else {
        return Ok(None);
    };

    let Some(underlying) = peer
        .fetch_optional_coin(info.underlying_coin_id, genesis_challenge)
        .await?
    else {
        return Ok(None);
    };

    let Some(parent) = peer
        .fetch_optional_coin_spend(underlying.coin.parent_coin_info, genesis_challenge)
        .await?
    else {
        return Ok(None);
    };

    let height = underlying
        .created_height
        .filter(|_| !peer.is_pending_spend(underlying.coin.parent_coin_info));
    let underlying_kind = match ChildKind::from_parent_with_flags(
        parent.coin,
        &parent.puzzle_reveal,
        &parent.solution,
        underlying.coin,
        peer.replay_flags(genesis_challenge, height).await?,
    ) {
        Ok(kind) => kind.without_purpose(),
        Err(error) => {
            warn!("Failed to parse underlying coin kind: {error}");
            return Ok(None);
        }
    };

    Ok(Some(OptionContext {
        underlying_parent: parent.coin,
        underlying,
        underlying_kind,
        metadata,
        creator_puzzle_hash: hint,
    }))
}
