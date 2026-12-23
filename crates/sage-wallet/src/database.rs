use std::{
    collections::{HashMap, HashSet},
    time::{SystemTime, UNIX_EPOCH},
};

use chia_wallet_sdk::{
    chia::puzzle_types::LineageProof,
    driver::{PartialOffer, PartialOfferAsset, PartialOfferInfo},
    prelude::*,
};
use sage_assets::base64_data_uri;
use sage_database::{
    Asset, AssetKind, Database, DatabaseTx, DidCoinInfo, NftCoinInfo, OfferStatus, OptionCoinInfo,
    ParsedNftMetadata, PartialOfferFillRow, PartialOfferRow, SerializedNftInfo, VaultTransaction,
};
use tracing::{error, warn};

use crate::{
    ChildKind, OptionContext, PartialOfferSpend, PublishedPartialOffer, PuzzleContext, Transaction,
    WalletError, WalletPeer, compute_nft_info, encode_partial_offer_coin, verify_vault_reserved,
};

/// Whether any of the custody p2 puzzle hashes of a coin of this kind belong to the wallet.
async fn has_custody_p2_puzzle_hash(
    tx: &mut DatabaseTx<'_>,
    kind: &ChildKind,
) -> Result<bool, WalletError> {
    for custody_p2_puzzle_hash in kind.custody_p2_puzzle_hashes() {
        if tx.is_custody_p2_puzzle_hash(custody_p2_puzzle_hash).await? {
            return Ok(true);
        }
    }

    Ok(false)
}

pub async fn validate_wallet_coin(
    tx: &mut DatabaseTx<'_>,
    coin_id: Bytes32,
    info: &ChildKind,
) -> Result<bool, WalletError> {
    if !has_custody_p2_puzzle_hash(tx, info).await? {
        warn!(
            "Deleting coin {} because it isn't relevant to this wallet",
            coin_id
        );
        tx.delete_coin(coin_id).await?;
        return Ok(false);
    }

    Ok(true)
}

/// Saves the asset of a CAT coin, unless the coin's hidden puzzle hash conflicts with what the
/// wallet already has for the asset, in which case the coin is deleted and this returns false.
async fn insert_cat_asset(
    tx: &mut DatabaseTx<'_>,
    coin_id: Bytes32,
    info: &CatInfo,
) -> Result<bool, WalletError> {
    if let Some(hidden_puzzle_hash) = tx.existing_hidden_puzzle_hash(info.asset_id).await? {
        match (hidden_puzzle_hash, info.hidden_puzzle_hash) {
            (None, Some(hidden_puzzle_hash)) => {
                warn!(
                    "Received a CAT coin with hidden puzzle hash {hidden_puzzle_hash}, \
                    but we already have an asset with no hidden puzzle hash. This is a \
                    security risk, so the coin has been deleted."
                );
                tx.delete_coin(coin_id).await?;
                return Ok(false);
            }
            (Some(hidden_puzzle_hash), None) => {
                error!(
                    "Received a CAT coin without a hidden puzzle hash, but we already \
                    synced one or more coins with hidden puzzle hash {hidden_puzzle_hash}. \
                    The existing coins have been immediately deleted as they will pollute \
                    legitimate CAT coins with the same asset id."
                );
                tx.delete_asset_coins(info.asset_id).await?;
            }
            (None, None) => {}
            (Some(old), Some(new)) => {
                if old != new {
                    warn!(
                        "Received a CAT coin with a different hidden puzzle hash than \
                        the one we already have. The new coin has been deleted as it \
                        will pollute legitimate CAT coins with the same asset id."
                    );
                    tx.delete_coin(coin_id).await?;
                    return Ok(false);
                }
            }
        }
    }

    tx.insert_asset(Asset {
        hash: info.asset_id,
        name: None,
        ticker: None,
        precision: 3,
        icon_url: None,
        description: None,
        is_sensitive_content: false,
        is_visible: true,
        hidden_puzzle_hash: info.hidden_puzzle_hash,
        kind: AssetKind::Token,
    })
    .await?;

    tx.update_asset_kind(info.asset_id, AssetKind::Token)
        .await?;

    tx.update_hidden_puzzle_hash(info.asset_id, info.hidden_puzzle_hash)
        .await?;

    Ok(true)
}

pub async fn insert_puzzle(
    tx: &mut DatabaseTx<'_>,
    coin_state: CoinState,
    info: ChildKind,
    context: PuzzleContext,
    underlying_p2_puzzle_hash: Option<Bytes32>,
) -> Result<bool, WalletError> {
    let coin_id = coin_state.coin.coin_id();

    // It's an XCH coin, so we don't care about the child kind
    if let Some(underlying_p2_puzzle_hash) = underlying_p2_puzzle_hash
        && coin_state.coin.puzzle_hash == underlying_p2_puzzle_hash
    {
        tx.update_coin(coin_id, Bytes32::default(), underlying_p2_puzzle_hash)
            .await?;
        return Ok(true);
    }

    // The option says what this coin has to be, so its memos don't matter.
    let info = if underlying_p2_puzzle_hash.is_some() {
        info.without_purpose()
    } else {
        info
    };

    match info {
        ChildKind::Launcher | ChildKind::Unknown => {
            warn!("Deleting coin {coin_id} because it has an unknown puzzle");
            tx.delete_coin(coin_id).await?;
            return Ok(false);
        }
        ChildKind::Clawback { info } => {
            if underlying_p2_puzzle_hash.is_some() {
                warn!("Deleting underlying coin {coin_id} because clawbacks are unsupported");
                tx.delete_coin(coin_id).await?;
                return Ok(false);
            }

            tx.insert_clawback_p2_puzzle(info).await?;

            tx.update_coin(coin_id, Bytes32::default(), info.tree_hash().into())
                .await?;
        }
        ChildKind::ClawbackV1 { info } => {
            if underlying_p2_puzzle_hash.is_some() {
                warn!("Deleting underlying coin {coin_id} because clawbacks are unsupported");
                tx.delete_coin(coin_id).await?;
                return Ok(false);
            }

            tx.insert_clawback_v1_p2_puzzle(info).await?;

            tx.update_coin(coin_id, Bytes32::default(), info.tree_hash().into())
                .await?;
        }
        ChildKind::Cat {
            info,
            lineage_proof,
            clawback,
        } => {
            if underlying_p2_puzzle_hash.is_some() && clawback.is_some() {
                warn!("Deleting underlying coin {coin_id} because clawbacks are unsupported");
                tx.delete_coin(coin_id).await?;
                return Ok(false);
            }

            tx.insert_lineage_proof(coin_id, lineage_proof).await?;

            if !insert_cat_asset(tx, coin_id, &info).await? {
                return Ok(false);
            }

            if let Some(clawback) = clawback {
                tx.insert_clawback_p2_puzzle(clawback).await?;
            }

            tx.update_coin(coin_id, info.asset_id, info.p2_puzzle_hash)
                .await?;
        }
        ChildKind::Did {
            lineage_proof,
            info,
            clawback,
        } => {
            if underlying_p2_puzzle_hash.is_some() {
                warn!("Deleting underlying coin {coin_id} because DIDs are unsupported");
                tx.delete_coin(coin_id).await?;
                return Ok(false);
            }

            tx.insert_lineage_proof(coin_id, lineage_proof).await?;

            let coin_info = DidCoinInfo {
                metadata: info.metadata,
                recovery_list_hash: info.recovery_list_hash,
                num_verifications_required: info.num_verifications_required,
            };

            tx.insert_asset(Asset {
                hash: info.launcher_id,
                name: None,
                ticker: None,
                precision: 1,
                icon_url: None,
                description: None,
                is_sensitive_content: false,
                is_visible: true,
                hidden_puzzle_hash: None,
                kind: AssetKind::Did,
            })
            .await?;
            tx.update_asset_kind(info.launcher_id, AssetKind::Did)
                .await?;

            tx.insert_did(info.launcher_id, &coin_info).await?;

            if coin_state.spent_height.is_none() {
                tx.update_did(info.launcher_id, &coin_info).await?;
            }

            if let Some(clawback) = clawback {
                tx.insert_clawback_p2_puzzle(clawback).await?;
            }

            tx.update_coin(coin_id, info.launcher_id, info.p2_puzzle_hash)
                .await?;
        }
        ChildKind::Nft {
            lineage_proof,
            info,
            metadata,
            clawback,
        } => {
            if underlying_p2_puzzle_hash.is_some() {
                warn!("Deleting underlying coin {coin_id} because NFTs are unsupported");
                tx.delete_coin(coin_id).await?;
                return Ok(false);
            }

            if let Some(clawback) = clawback {
                tx.insert_clawback_p2_puzzle(clawback).await?;
            }

            insert_nft(tx, coin_state, Some(lineage_proof), info, metadata, context).await?;
        }
        ChildKind::Option {
            lineage_proof,
            info,
            clawback,
        } => {
            if underlying_p2_puzzle_hash.is_some() {
                warn!(
                    "Deleting underlying coin {coin_id} because recursive option contracts are unsupported"
                );
                tx.delete_coin(coin_id).await?;
                return Ok(false);
            }

            let PuzzleContext::Option(context) = context else {
                warn!(
                    "Received an invalid option contract coin (either the metadata or underlying coin were invalid)"
                );
                tx.delete_coin(coin_id).await?;
                return Ok(false);
            };

            if let Some(clawback) = clawback {
                tx.insert_clawback_p2_puzzle(clawback).await?;
            }

            if !insert_option(tx, coin_state, Some(lineage_proof), info, context).await? {
                return Ok(false);
            }
        }
        ChildKind::PartialOffer {
            cat,
            p2_puzzle_hash,
            maker_puzzle_hash,
            requested_asset,
            info,
            published,
        } => {
            return insert_partial_offer_coin(
                tx,
                coin_state,
                cat,
                p2_puzzle_hash,
                maker_puzzle_hash,
                requested_asset,
                info,
                published,
            )
            .await;
        }
        ChildKind::VaultReserved {
            asset,
            p2_puzzle_hash,
            address,
            fixed_conditions,
            authorizing_puzzle_hash,
        } => {
            let is_own = match authorizing_puzzle_hash {
                Some(puzzle_hash) => tx.is_custody_p2_puzzle_hash(puzzle_hash).await?,
                None => false,
            };

            let reserved = match tx.vault_launcher_id().await? {
                Some(launcher_id) if is_own => {
                    verify_vault_reserved(launcher_id, p2_puzzle_hash, &fixed_conditions)?
                }
                _ => None,
            };

            // The memos mean nothing if they aren't true, or if it wasn't the vault that reserved
            // the coin. Then it's what it would be without them.
            let Some(reserved) = reserved.filter(|_| address != p2_puzzle_hash) else {
                if !validate_wallet_coin(tx, coin_id, &asset).await? {
                    return Ok(false);
                }

                return Box::pin(insert_puzzle(tx, coin_state, *asset, context, None)).await;
            };

            tx.insert_vault_reserved_p2_puzzle(p2_puzzle_hash, reserved, &fixed_conditions)
                .await?;

            if matches!(*asset, ChildKind::Unknown) {
                tx.update_coin(coin_id, Bytes32::default(), p2_puzzle_hash)
                    .await?;
                return Ok(true);
            }

            return Box::pin(insert_puzzle(tx, coin_state, *asset, context, None)).await;
        }
    }

    Ok(true)
}

fn unix_time() -> Result<u64, WalletError> {
    Ok(SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs())
}

/// The status of a partial offer whose funds are still in an unspent coin.
fn open_partial_offer_status(info: Option<&PartialOfferInfo>, timestamp: u64) -> OfferStatus {
    if info
        .and_then(|info| info.expiration)
        .is_some_and(|expiration| expiration <= timestamp)
    {
        OfferStatus::Expired
    } else {
        OfferStatus::Active
    }
}

/// Saves a coin of a partial offer whose maker is this wallet.
///
/// The first coin of an offer is found by its creation memos, and starts a new offer unless
/// the wallet already has it. A coin that a fill recreated is only accepted for the offer
/// which that fill belongs to.
///
/// Either way, the coin only gets its p2 puzzle, which is what counts it in the wallet's
/// balance and lets it be clawed back, once the offer's terms are known and produce its
/// puzzle hash. Until then the memos are all there is, and anyone can write those.
#[allow(clippy::too_many_arguments)]
async fn insert_partial_offer_coin(
    tx: &mut DatabaseTx<'_>,
    coin_state: CoinState,
    cat: Option<(CatInfo, LineageProof)>,
    p2_puzzle_hash: Bytes32,
    maker_puzzle_hash: Bytes32,
    requested_asset: PartialOfferAsset,
    info: Option<PartialOfferInfo>,
    published: Option<PublishedPartialOffer>,
) -> Result<bool, WalletError> {
    let coin = coin_state.coin;
    let coin_id = coin.coin_id();

    let offered_asset = if let Some((cat, lineage_proof)) = cat {
        tx.insert_lineage_proof(coin_id, lineage_proof).await?;

        if !insert_cat_asset(tx, coin_id, &cat).await? {
            return Ok(false);
        }

        PartialOfferAsset::Cat {
            asset_id: cat.asset_id,
            hidden_puzzle_hash: cat.hidden_puzzle_hash,
        }
    } else {
        PartialOfferAsset::Xch
    };

    let asset_hash = cat.map_or(Bytes32::default(), |(cat, _)| cat.asset_id);

    // These come from the chain as well, but they're only right if this wallet published them, they
    // produce the coin, and they say the same thing as the memos.
    let published_info = match published {
        Some(published)
            if tx
                .is_custody_p2_puzzle_hash(published.authorizing_puzzle_hash)
                .await? =>
        {
            Some(published.info)
        }
        _ => None,
    }
    .filter(|info| {
        info.puzzle_hash() == coin.puzzle_hash
            && info.maker_puzzle_hash == maker_puzzle_hash
            && info.offered_asset == offered_asset
            && info.requested_asset == requested_asset
    });

    let row = tx.partial_offer_for_coin(coin_id).await?;

    let Some(row) = row else {
        if info.is_some() {
            warn!("Deleting partial offer coin {coin_id} because its offer isn't tracked");
            tx.delete_coin(coin_id).await?;
            return Ok(false);
        }

        // A coin that the wallet can already spend is its own, whatever its memos say. Starting
        // an offer for it would only lock it up.
        if tx.is_custody_p2_puzzle_hash(p2_puzzle_hash).await? {
            tx.update_coin(coin_id, asset_hash, p2_puzzle_hash).await?;
            return Ok(true);
        }

        // The requested asset comes from memos that anyone can write, so it stays with the
        // offer. Saving it as an asset would let the memos decide whether this wallet treats
        // the CAT as revocable in the offers it makes later.
        tx.insert_partial_offer(&PartialOfferRow {
            claw_back_coin_id: None,
            offer_id: coin_id,
            coin_id: Some(coin_id),
            offered_asset,
            requested_asset,
            maker_puzzle_hash,
            initial_amount: coin.amount,
            info: published_info,
            status: if coin_state.created_height.is_some() {
                open_partial_offer_status(published_info.as_ref(), unix_time()?)
            } else {
                OfferStatus::Pending
            },
            encoded_offer: published_info
                .map(|info| {
                    let lineage_proof = cat.map(|(_, lineage_proof)| lineage_proof);
                    encode_partial_offer_coin(PartialOffer::new(coin, lineage_proof, info))
                })
                .transpose()?,
            inserted_timestamp: unix_time()?,
        })
        .await?;

        // If the terms aren't known, neither is the p2 puzzle, and this only sets the asset.
        if let Some(info) = &published_info {
            tx.insert_partial_offer_p2_puzzle(info).await?;
        }

        tx.update_coin(coin_id, asset_hash, p2_puzzle_hash).await?;

        return Ok(true);
    };

    if row.maker_puzzle_hash != maker_puzzle_hash
        || row.offered_asset != offered_asset
        || row.requested_asset != requested_asset
        || (row.info.is_some() && info.is_some() && row.info != info)
    {
        warn!("Deleting partial offer coin {coin_id} because it doesn't match its offer");
        tx.delete_coin(coin_id).await?;
        return Ok(false);
    }

    let verified_info = row
        .info
        .or(info)
        .filter(|info| info.puzzle_hash() == coin.puzzle_hash);

    if let Some(info) = &verified_info {
        tx.insert_partial_offer_p2_puzzle(info).await?;
    }

    tx.update_coin(coin_id, asset_hash, p2_puzzle_hash).await?;

    // The first coin of an offer the wallet saved is seen for the first time, or after the
    // transaction which creates it was thought to have failed.
    if row.offer_id == coin_id
        && coin_state.spent_height.is_none()
        && matches!(row.status, OfferStatus::Pending | OfferStatus::Cancelled)
    {
        let status = if coin_state.created_height.is_some() {
            open_partial_offer_status(row.info.as_ref(), unix_time()?)
        } else {
            OfferStatus::Pending
        };

        tx.set_partial_offer_coin(row.offer_id, Some(coin_id), None, status)
            .await?;
    }

    Ok(true)
}

/// Takes a partial offer back to one of its coins, when a coin state shows that the fill
/// which spent the coin is no longer on chain (after a reorg). The fills from that one on are
/// forgotten, and recorded again from the chain if the coin is still spent. The maker's terms
/// are kept.
///
/// Returns the offer and its new status, if the coin state undid a fill.
pub async fn rewind_partial_offer(
    tx: &mut DatabaseTx<'_>,
    coin_state: CoinState,
) -> Result<Option<(Bytes32, OfferStatus)>, WalletError> {
    let coin_id = coin_state.coin.coin_id();

    let Some(offer_id) = tx
        .rewind_partial_offer(coin_id, coin_state.spent_height)
        .await?
    else {
        return Ok(None);
    };

    let Some(row) = tx.partial_offer(offer_id).await? else {
        return Ok(None);
    };

    let encoded_offer = match (row.info, tx.partial_offer_coin(coin_id).await?) {
        (Some(info), Some((coin, lineage_proof))) if info.puzzle_hash() == coin.puzzle_hash => {
            Some(encode_partial_offer_coin(PartialOffer::new(
                coin,
                lineage_proof,
                info,
            ))?)
        }
        _ => None,
    };

    let status = if coin_state.created_height.is_some() {
        open_partial_offer_status(row.info.as_ref(), unix_time()?)
    } else {
        OfferStatus::Pending
    };

    tx.set_partial_offer_coin(offer_id, Some(coin_id), encoded_offer, status)
        .await?;

    Ok(Some((offer_id, status)))
}

/// Records what the spend of a partial offer's coin did to the offer, and returns its new
/// status.
pub async fn apply_partial_offer_spend(
    tx: &mut DatabaseTx<'_>,
    row: &PartialOfferRow,
    coin_state: CoinState,
    spend: PartialOfferSpend,
) -> Result<OfferStatus, WalletError> {
    let coin_id = coin_state.coin.coin_id();

    let PartialOfferSpend::Fill {
        info,
        requested_amount,
        offered_amount,
        child,
        encoded_child,
    } = spend
    else {
        // The coin and height are kept, so that the offer holds its funds again if a reorg
        // undoes the claw back.
        tx.set_partial_offer_claw_back(
            row.offer_id,
            coin_id,
            coin_state.spent_height.unwrap_or_default(),
        )
        .await?;

        return Ok(OfferStatus::Cancelled);
    };

    // The first fill reveals the terms of an offer that was found on chain, which also proves
    // that the coin it spent was a partial offer.
    if row.info.is_none() {
        tx.set_partial_offer_info(row.offer_id, &info, None).await?;
        tx.insert_partial_offer_p2_puzzle(&info).await?;

        let asset_hash = match info.offered_asset {
            PartialOfferAsset::Xch => Bytes32::default(),
            PartialOfferAsset::Cat { asset_id, .. } => asset_id,
        };

        tx.update_coin(coin_id, asset_hash, info.p2_puzzle_hash())
            .await?;
    }

    tx.insert_partial_offer_fill(
        row.offer_id,
        PartialOfferFillRow {
            coin_id,
            requested_amount,
            offered_amount,
            height: coin_state.spent_height.unwrap_or_default(),
            timestamp: None,
        },
    )
    .await?;

    let status = if let Some(child) = child {
        // If the recreated coin is already known as spent, its spend is read again, so that
        // the fills after this one are recorded in order once this one was (again).
        tx.set_children_unsynced(child.coin.coin_id()).await?;

        open_partial_offer_status(Some(&info), unix_time()?)
    } else {
        OfferStatus::Completed
    };

    tx.set_partial_offer_coin(
        row.offer_id,
        child.map(|child| child.coin.coin_id()),
        encoded_child,
        status,
    )
    .await?;

    Ok(status)
}

pub async fn insert_nft(
    tx: &mut DatabaseTx<'_>,
    coin_state: CoinState,
    lineage_proof: Option<LineageProof>,
    info: SerializedNftInfo,
    metadata: Option<ParsedNftMetadata>,
    context: PuzzleContext,
) -> Result<(), WalletError> {
    if let Some(lineage_proof) = lineage_proof {
        tx.insert_lineage_proof(coin_state.coin.coin_id(), lineage_proof)
            .await?;
    }

    let icon_url =
        if let Some(data_hash) = metadata.as_ref().and_then(|metadata| metadata.data_hash) {
            tx.icon(data_hash)
                .await?
                .map(|icon| base64_data_uri(&icon.data, "image/png"))
        } else {
            None
        };

    let mut asset = Asset {
        hash: info.launcher_id,
        name: None,
        ticker: None,
        precision: 1,
        icon_url,
        description: None,
        is_sensitive_content: false,
        is_visible: true,
        hidden_puzzle_hash: None,
        kind: AssetKind::Nft,
    };

    let mut coin_info = NftCoinInfo {
        collection_hash: Bytes32::default(),
        collection_name: None,
        minter_hash: match context {
            PuzzleContext::Nft { minter_hash } => minter_hash,
            _ => None,
        },
        owner_hash: info.current_owner,
        metadata: info.metadata,
        metadata_updater_puzzle_hash: info.metadata_updater_puzzle_hash,
        royalty_puzzle_hash: info.royalty_puzzle_hash,
        royalty_basis_points: info.royalty_basis_points,
        data_hash: metadata.as_ref().and_then(|m| m.data_hash),
        metadata_hash: metadata.as_ref().and_then(|m| m.metadata_hash),
        license_hash: metadata.as_ref().and_then(|m| m.license_hash),
        edition_number: metadata.as_ref().and_then(|m| m.edition_number),
        edition_total: metadata.as_ref().and_then(|m| m.edition_total),
        display_name: metadata.as_ref().and_then(|m| m.display_name.clone()),
    };

    if let Some(metadata_hash) = &metadata.as_ref().and_then(|m| m.metadata_hash)
        && let Some(blob) = tx.file_data(*metadata_hash).await?
    {
        let computed = compute_nft_info(coin_info.minter_hash, &blob);
        asset.name = computed.name;
        asset.description = computed.description;
        asset.is_sensitive_content = computed.sensitive_content;

        if let Some(collection) = computed.collection {
            coin_info.collection_hash = collection.hash;
            tx.insert_collection(collection).await?;
        }
    }

    // The display name from on-chain metadata takes precedence over the metadata file's name
    if let Some(display_name) = &coin_info.display_name {
        asset.name = Some(display_name.clone());
    }

    let is_current = coin_state.spent_height.is_none() || lineage_proof.is_none();
    let is_mutable = !coin_info.metadata_updater_kind().is_append_only();

    // A mutable NFT's earlier versions may have had different metadata, so only its current
    // version sets its name, description, and icon.
    if !is_current && is_mutable {
        asset.name = None;
        asset.description = None;
        asset.icon_url = None;
        asset.is_sensitive_content = false;
    }

    // Mutable NFTs can replace their metadata, so when their files or display name change,
    // the name and icon from the previous metadata are cleared rather than kept. They're
    // filled in again once the new files are downloaded.
    //
    // This includes the first time the NFT is synced, since any name and icon saved before
    // then came from an offer's claimed metadata rather than the NFT itself.
    if is_current
        && is_mutable
        && tx.nft_display_source(info.launcher_id).await?
            != Some((
                coin_info.data_hash,
                coin_info.metadata_hash,
                coin_info.display_name.clone(),
            ))
    {
        tx.reset_nft_asset_display(
            asset.hash,
            asset.name.clone(),
            asset.description.clone(),
            asset.icon_url.clone(),
            asset.is_sensitive_content,
        )
        .await?;
    }

    tx.insert_asset(asset).await?;
    tx.update_asset_kind(info.launcher_id, AssetKind::Nft)
        .await?;

    tx.insert_nft(info.launcher_id, &coin_info).await?;

    if is_current {
        tx.update_nft(info.launcher_id, &coin_info).await?;
    }

    if lineage_proof.is_some() {
        tx.update_coin(
            coin_state.coin.coin_id(),
            info.launcher_id,
            info.p2_puzzle_hash,
        )
        .await?;
    }

    let (data_uris, metadata_uris, license_uris) = metadata.map_or_default(|metadata| {
        (
            metadata.data_uris,
            metadata.metadata_uris,
            metadata.license_uris,
        )
    });

    if let Some(hash) = coin_info.data_hash {
        tx.insert_file(hash).await?;

        for uri in data_uris {
            tx.insert_file_uri(hash, uri).await?;
        }
    }

    if let Some(hash) = coin_info.metadata_hash {
        tx.insert_file(hash).await?;

        for uri in metadata_uris {
            tx.insert_file_uri(hash, uri).await?;
        }
    }

    if let Some(hash) = coin_info.license_hash {
        tx.insert_file(hash).await?;

        for uri in license_uris {
            tx.insert_file_uri(hash, uri).await?;
        }
    }

    Ok(())
}

pub async fn insert_option(
    tx: &mut DatabaseTx<'_>,
    coin_state: CoinState,
    lineage_proof: Option<LineageProof>,
    info: OptionInfo,
    context: OptionContext,
) -> Result<bool, WalletError> {
    let coin_id = coin_state.coin.coin_id();

    let underlying = OptionUnderlying::new(
        info.launcher_id,
        context.creator_puzzle_hash,
        context.metadata.expiration_seconds,
        context.underlying.coin.amount,
        context.metadata.strike_type,
    );

    let underlying_p2_puzzle_hash = match &context.underlying_kind {
        ChildKind::Cat {
            info,
            clawback: None,
            ..
        } => info.p2_puzzle_hash,
        _ => context.underlying.coin.puzzle_hash,
    };

    // Nothing is saved or deleted for the underlying coin unless it's locked for this option.
    if !info.is_backed_by(
        &underlying,
        context.underlying.coin,
        underlying_p2_puzzle_hash,
    ) {
        warn!(
            "Deleting option contract coin {coin_id} because its underlying coin or terms aren't what it says"
        );
        tx.delete_coin(coin_id).await?;
        return Ok(false);
    }

    if let Some(lineage_proof) = lineage_proof {
        tx.insert_lineage_proof(coin_id, lineage_proof).await?;
    }

    let (strike_asset_hash, strike_hidden_puzzle_hash) = match context.metadata.strike_type {
        OptionType::Xch { .. } => (Bytes32::default(), None),
        OptionType::Cat { asset_id, .. } => (asset_id, None),
        OptionType::RevocableCat {
            asset_id,
            hidden_puzzle_hash,
            ..
        } => (asset_id, Some(hidden_puzzle_hash)),
        OptionType::Nft { .. } => {
            warn!("Received an option contract coin with an unsupported strike type, deleting it");
            tx.delete_coin(coin_id).await?;
            return Ok(false);
        }
    };

    if context.metadata.strike_type.is_hinted() {
        // What an asset is, is only certain if the wallet has had a coin of it. Otherwise, it may
        // just be what an offer says.
        let is_other_asset = tx
            .existing_hidden_puzzle_hash(strike_asset_hash)
            .await?
            .is_some()
            && tx
                .asset(strike_asset_hash)
                .await?
                .is_some_and(|asset| asset.kind != AssetKind::Token);

        // The first of these is how XCH is saved.
        if strike_asset_hash == Bytes32::default()
            || strike_asset_hash == info.launcher_id
            || is_other_asset
        {
            warn!("Deleting option contract coin {coin_id} because its strike isn't a CAT");
            tx.delete_coin(coin_id).await?;
            return Ok(false);
        }

        // Anyone can make an option, so it doesn't decide whether the wallet treats the CAT itself
        // as revocable.
        tx.insert_asset(Asset {
            hash: strike_asset_hash,
            name: None,
            ticker: None,
            precision: 3,
            icon_url: None,
            description: None,
            is_sensitive_content: false,
            is_visible: true,
            hidden_puzzle_hash: None,
            kind: AssetKind::Token,
        })
        .await?;
    }

    let coin_info = OptionCoinInfo {
        underlying_coin_hash: info.underlying_coin_id,
        underlying_delegated_puzzle_hash: info.underlying_delegated_puzzle_hash,
        strike_asset_hash,
        strike_hidden_puzzle_hash,
        strike_amount: context.metadata.strike_type.amount(),
    };

    let mut asset = Asset {
        hash: info.launcher_id,
        name: None,
        ticker: None,
        precision: 1,
        icon_url: None,
        description: None,
        is_sensitive_content: false,
        is_visible: true,
        hidden_puzzle_hash: None,
        kind: AssetKind::Option,
    };

    tx.insert_asset(asset.clone()).await?;
    tx.update_asset_kind(info.launcher_id, AssetKind::Option)
        .await?;

    // We need to insert the underlying coin first so we can insert the option row
    if let Some(height) = context.underlying.created_height {
        tx.insert_height(height).await?;
    }

    if let Some(height) = context.underlying.spent_height {
        tx.insert_height(height).await?;
    }

    tx.insert_coin(context.underlying).await?;

    // This never changes, but it may have been saved before it was checked
    tx.insert_option(info.launcher_id, &coin_info).await?;

    if lineage_proof.is_some() {
        tx.update_coin(
            coin_state.coin.coin_id(),
            info.launcher_id,
            info.p2_puzzle_hash,
        )
        .await?;
    }

    // Now we can insert the option underlying p2 puzzle and asset
    tx.insert_option_p2_puzzle(underlying).await?;

    // TODO: Is it okay to recursively call insert here? We don't allow nested options, so I think so for now.
    let is_underlying_inserted = Box::pin(insert_puzzle(
        tx,
        context.underlying,
        context.underlying_kind.clone(),
        PuzzleContext::None,
        Some(underlying.tree_hash().into()),
    ))
    .await?;

    if !is_underlying_inserted {
        warn!("Failed to insert underlying coin {coin_id}, deleting the option contract coin");
        tx.delete_coin(coin_id).await?;
        return Ok(false);
    }

    let underlying_asset_hash = match &context.underlying_kind {
        ChildKind::Cat { info, .. } => info.asset_id,
        ChildKind::Unknown => Bytes32::default(),
        _ => return Ok(true),
    };

    let underlying_asset = tx.asset(underlying_asset_hash).await?;
    let strike_asset = tx.asset(strike_asset_hash).await?;

    let underlying_ticker = underlying_asset
        .and_then(|asset| asset.ticker)
        .unwrap_or("Unknown".to_string());

    let strike_ticker = strike_asset
        .and_then(|asset| asset.ticker)
        .unwrap_or("Unknown".to_string());

    asset.name = Some(format!("{underlying_ticker} / {strike_ticker}"));

    tx.insert_asset(asset).await?;

    Ok(true)
}

/// The ids of the coins the transaction creates.
fn output_coin_ids(transaction: &Transaction) -> HashSet<Bytes32> {
    transaction
        .inputs
        .iter()
        .flat_map(|input| &input.outputs)
        .map(|output| output.coin.coin_id())
        .collect()
}

/// Whether [`insert_transaction`] would attach any of the wallet's coins to the transaction,
/// either a coin it spends or one it creates.
pub async fn is_wallet_transaction(
    db: &Database,
    transaction: &Transaction,
) -> Result<bool, WalletError> {
    let mut tx = db.tx().await?;
    let output_coin_ids = output_coin_ids(transaction);

    for input in &transaction.inputs {
        let coin_id = input.coin_spend.coin.coin_id();

        if !output_coin_ids.contains(&coin_id) && tx.is_known_coin(coin_id).await? {
            return Ok(true);
        }

        for output in &input.outputs {
            if tx
                .is_custody_p2_puzzle_hash(output.coin.puzzle_hash)
                .await?
                || has_custody_p2_puzzle_hash(&mut tx, &output.kind).await?
            {
                return Ok(true);
            }
        }
    }

    Ok(false)
}

/// Whether the wallet already knows the transaction left the mempool by being confirmed,
/// because a coin it spends is spent or a coin it creates exists.
async fn is_confirmed(
    tx: &mut DatabaseTx<'_>,
    transaction: &Transaction,
) -> Result<bool, WalletError> {
    for input in &transaction.inputs {
        let spent = tx
            .coin_heights(input.coin_spend.coin.coin_id())
            .await?
            .is_some_and(|heights| heights.spent_height.is_some());

        if spent {
            return Ok(true);
        }

        for output in &input.outputs {
            let created = tx
                .coin_heights(output.coin.coin_id())
                .await?
                .is_some_and(|heights| heights.created_height.is_some());

            if created {
                return Ok(true);
            }
        }
    }

    Ok(false)
}

/// Removes a pending transaction that can no longer be included, so the coins it spends can be
/// spent again and the coins it would have created are forgotten.
pub async fn remove_failed_transaction(
    db: &Database,
    transaction_id: Bytes32,
) -> Result<(), WalletError> {
    let mut tx = db.tx().await?;
    tx.set_transaction_children_unsynced(transaction_id).await?;
    tx.remove_mempool_item(transaction_id).await?;
    tx.delete_vault_transaction(transaction_id).await?;
    tx.commit().await?;
    Ok(())
}

/// Inserts a transaction the wallet submits, and returns the coin ids to subscribe to.
pub async fn insert_transaction(
    db: &Database,
    peer: &WalletPeer,
    genesis_challenge: Bytes32,
    transaction_id: Bytes32,
    transaction: Transaction,
    aggregated_signature: Signature,
) -> Result<Vec<Bytes32>, WalletError> {
    let prepared = prepare_transaction(peer, genesis_challenge, transaction).await?;

    let mut tx = db.tx().await?;
    let subscriptions =
        write_transaction(&mut tx, transaction_id, aggregated_signature, prepared).await?;
    tx.commit().await?;

    Ok(subscriptions)
}

/// Inserts a transaction that a vault submits, whose coins are kept until it's final.
pub async fn insert_vault_transaction(
    db: &Database,
    peer: &WalletPeer,
    genesis_challenge: Bytes32,
    vault_transaction: VaultTransaction,
) -> Result<Vec<Bytes32>, WalletError> {
    let coin_spends = vault_transaction.spend_bundle.coin_spends.clone();
    let transaction = Transaction::from_coin_spends(coin_spends)?;
    let prepared = prepare_transaction(peer, genesis_challenge, transaction).await?;

    let mut tx = db.tx().await?;
    tx.insert_vault_transaction(&vault_transaction).await?;
    let subscriptions = write_transaction(
        &mut tx,
        vault_transaction.hash,
        vault_transaction.spend_bundle.aggregated_signature,
        prepared,
    )
    .await?;
    tx.commit().await?;

    Ok(subscriptions)
}

/// Inserts a vault's transaction again after the wallet forgot that it's pending, so that it's
/// submitted. Returns [`None`] if the wallet knows that it was confirmed.
pub async fn restore_vault_transaction(
    db: &Database,
    peer: &WalletPeer,
    genesis_challenge: Bytes32,
    vault_transaction: VaultTransaction,
) -> Result<Option<Vec<Bytes32>>, WalletError> {
    let spend_bundle = vault_transaction.spend_bundle;
    let transaction = Transaction::from_coin_spends(spend_bundle.coin_spends)?;
    let prepared = prepare_transaction(peer, genesis_challenge, transaction).await?;

    let mut tx = db.tx().await?;

    if is_confirmed(&mut tx, &prepared.transaction).await? {
        return Ok(None);
    }

    let subscriptions = write_transaction(
        &mut tx,
        vault_transaction.hash,
        spend_bundle.aggregated_signature,
        prepared,
    )
    .await?;
    tx.commit().await?;

    Ok(Some(subscriptions))
}

/// Inserts a transaction found in a peer's mempool as already submitted, and returns the coin
/// ids to subscribe to, or [`None`] if it was already confirmed.
///
/// Unlike a transaction the wallet submits, it may be confirmed while it's being fetched, and
/// inserting it then would reset the heights of its confirmed coins. That's checked in the same
/// database transaction as the insert, so a coin state update that confirms it either comes
/// first and is seen here, or comes after and confirms the inserted item.
///
/// If the vault signed it, `vault_transaction` keeps its coins until it's final.
pub async fn insert_discovered_transaction(
    db: &Database,
    peer: &WalletPeer,
    genesis_challenge: Bytes32,
    transaction_id: Bytes32,
    transaction: Transaction,
    aggregated_signature: Signature,
    vault_transaction: Option<&VaultTransaction>,
) -> Result<Option<Vec<Bytes32>>, WalletError> {
    let prepared = prepare_transaction(peer, genesis_challenge, transaction).await?;

    let mut tx = db.tx().await?;

    if is_confirmed(&mut tx, &prepared.transaction).await? {
        return Ok(None);
    }

    if let Some(vault_transaction) = vault_transaction {
        tx.insert_vault_transaction(vault_transaction).await?;
    }

    let subscriptions =
        write_transaction(&mut tx, transaction_id, aggregated_signature, prepared).await?;

    // It's already in the peer's mempool, so it isn't submitted again right away.
    tx.update_mempool_item_time(transaction_id).await?;

    tx.commit().await?;

    Ok(Some(subscriptions))
}

/// A transaction with what inserting it needs from the peer, fetched before the database
/// transaction is opened.
struct PreparedTransaction {
    transaction: Transaction,
    coin_spends: HashMap<Bytes32, CoinSpend>,
    output_coin_ids: HashSet<Bytes32>,
    puzzle_contexts: HashMap<Bytes32, PuzzleContext>,
}

async fn prepare_transaction(
    peer: &WalletPeer,
    genesis_challenge: Bytes32,
    transaction: Transaction,
) -> Result<PreparedTransaction, WalletError> {
    // Make lookups faster for inputs and outputs, and prepare pending coin spends.
    let mut coin_spends = HashMap::new();
    let mut cached_coin_states = HashMap::new();

    for input in &transaction.inputs {
        coin_spends.insert(input.coin_spend.coin.coin_id(), input.coin_spend.clone());

        for output in &input.outputs {
            cached_coin_states.insert(
                output.coin.coin_id(),
                CoinState::new(output.coin, None, None),
            );
        }
    }

    let peer = peer.with_pending(cached_coin_states, coin_spends.clone());

    let mut puzzle_contexts = HashMap::new();

    for input in &transaction.inputs {
        for output in &input.outputs {
            let context = PuzzleContext::fetch(&peer, genesis_challenge, &output.kind).await?;
            puzzle_contexts.insert(output.coin.coin_id(), context);
        }
    }

    Ok(PreparedTransaction {
        output_coin_ids: output_coin_ids(&transaction),
        transaction,
        coin_spends,
        puzzle_contexts,
    })
}

/// Writes the transaction and its coins into the database, and returns the coin ids to
/// subscribe to.
async fn write_transaction(
    tx: &mut DatabaseTx<'_>,
    transaction_id: Bytes32,
    aggregated_signature: Signature,
    prepared: PreparedTransaction,
) -> Result<Vec<Bytes32>, WalletError> {
    let PreparedTransaction {
        transaction,
        coin_spends,
        output_coin_ids,
        puzzle_contexts,
    } = prepared;

    tx.insert_mempool_item(transaction_id, aggregated_signature, transaction.fee)
        .await?;

    let mut subscriptions = Vec::new();

    for (index, input) in transaction.inputs.iter().enumerate() {
        let input_coin_id = input.coin_spend.coin.coin_id();

        // Insert the spend into the database in the proper order so it can be reconstructed later.
        tx.insert_mempool_spend(transaction_id, input.coin_spend.clone(), index)
            .await?;

        // If the coin isn't ephemeral (exists on-chain) and we already have it in the database,
        // we can attach it to the transaction as our coin for display purposes.
        if !output_coin_ids.contains(&input_coin_id) && tx.is_known_coin(input_coin_id).await? {
            tx.insert_mempool_coin(transaction_id, input_coin_id, true, false)
                .await?;
        }

        for output in &input.outputs {
            // Coins that don't exist on-chain yet don't have a created or spent height.
            let coin_state = CoinState::new(output.coin, None, None);
            let coin_id = output.coin.coin_id();

            // If it's an XCH coin, we can insert it and sync it immediately.
            // Attach it to the transaction as an output for display purposes.
            if tx
                .is_custody_p2_puzzle_hash(output.coin.puzzle_hash)
                .await?
            {
                tx.insert_coin(coin_state).await?;

                tx.update_coin(coin_id, Bytes32::default(), output.coin.puzzle_hash)
                    .await?;

                tx.insert_mempool_coin(
                    transaction_id,
                    coin_id,
                    coin_spends.contains_key(&coin_id),
                    true,
                )
                .await?;

                continue;
            }

            // We don't want to insert output coins that we won't own in the future.
            if !has_custody_p2_puzzle_hash(tx, &output.kind).await? {
                continue;
            }

            // Insert the coin into the database and attach it to the transaction as an output for display purposes.
            tx.insert_coin(coin_state).await?;

            tx.insert_mempool_coin(
                transaction_id,
                coin_id,
                coin_spends.contains_key(&coin_id),
                true,
            )
            .await?;

            // Do the busy work of inserting the asset information into the database now that the coin exists.

            let is_inserted = validate_wallet_coin(tx, coin_id, &output.kind).await?
                && insert_puzzle(
                    tx,
                    coin_state,
                    output.kind.clone(),
                    puzzle_contexts
                        .get(&output.coin.coin_id())
                        .cloned()
                        .unwrap_or_default(),
                    None,
                )
                .await?;

            if is_inserted {
                // We should subscribe to the coin so we know when it's created on-chain.
                if output.kind.subscribe() {
                    subscriptions.push(coin_id);
                }

                if let Some(PuzzleContext::Option(context)) = puzzle_contexts.get(&coin_id) {
                    subscriptions.push(context.underlying.coin.coin_id());
                }
            }
        }
    }

    for input in transaction.inputs {
        // The spend of a partial offer coin is how the wallet learns that the offer was filled
        // or clawed back, so it's left to be synced once the transaction is confirmed.
        if tx
            .partial_offer_for_coin(input.coin_spend.coin.coin_id())
            .await?
            .is_some()
        {
            continue;
        }

        // We are inserting the children as part of inserting the transaction, so we don't need to do it again
        tx.set_children_synced(input.coin_spend.coin.coin_id())
            .await?;
    }

    Ok(subscriptions)
}
