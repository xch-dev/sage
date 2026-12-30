use chia_wallet_sdk::{
    chia::puzzle_types::LineageProof,
    driver::{
        PartialOffer, PartialOfferAsset, PartialOfferBundle, PartialOfferInfo, decode_partial_offer,
    },
    prelude::*,
};
use sage_api::{
    Amount, ImportOfferResponse, MakePartialOffer, MakePartialOfferResponse, OfferAsset, OfferKind,
    OfferRecord, OfferSummary, PartialOfferFill, PartialOfferSummary, TakeOffer, ViewOfferResponse,
};
use sage_database::{OfferStatus, PartialOfferFillRow, PartialOfferRow};
use sage_wallet::{
    PartialOfferRequest, PartialOfferResolution, ResolvedPartialOffer, SpendGuard, TakenOffer,
    Wallet, WalletError, decode_partial_offer_hint, encode_partial_offer_coin,
    resolve_partial_offer,
};

use crate::{
    Deadline, Error, Result, Sage, build_with_fee, encode_offer_status, parse_amount,
    parse_asset_id, parse_token_id, selectable_coin_ids, unix_time,
};

fn invalid(reason: &'static str) -> Error {
    Error::Wallet(WalletError::InvalidPartialOffer(reason))
}

fn asset_hash(asset: PartialOfferAsset) -> Bytes32 {
    match asset {
        PartialOfferAsset::Xch => Bytes32::default(),
        PartialOfferAsset::Cat { asset_id, .. } => asset_id,
    }
}

/// Decodes a partial offer string, making sure that its terms produce the coin it describes.
fn decode_bundle(offer: &str) -> Result<PartialOfferBundle> {
    let spend_bundle = decode_partial_offer(offer.trim())?;

    let mut allocator = Allocator::new();
    let bundle = PartialOfferBundle::from_spend_bundle(&mut allocator, &spend_bundle)?;

    check_partial_terms(bundle.partial_offer())?;
    Ok(bundle)
}

fn check_partial_terms(partial_offer: &PartialOffer) -> Result<()> {
    if partial_offer.info.puzzle_hash() != partial_offer.coin.puzzle_hash {
        return Err(invalid("the terms don't match the offer coin"));
    }

    for asset in [
        partial_offer.info.offered_asset,
        partial_offer.info.requested_asset,
    ] {
        if matches!(asset, PartialOfferAsset::Cat { asset_id, .. } if asset_id == Bytes32::default())
        {
            return Err(invalid("an asset id of all zeroes can't be a CAT"));
        }
    }

    Ok(())
}

/// A new quote can include the maker's unconfirmed creation spends.
/// Recovering a synced coin uses only its terms and never signs those spends.
fn check_creation(bundle: &PartialOfferBundle) -> Result<()> {
    if !bundle.spend_bundle().coin_spends.is_empty() {
        sage_wallet::parse_offer(&mut Allocator::new(), bundle.spend_bundle())?;
    }
    Ok(())
}

/// What's known about a partial offer when it's summarized.
struct PartialOfferState {
    claw_back_coin_id: Option<Bytes32>,
    offered_asset: PartialOfferAsset,
    requested_asset: PartialOfferAsset,
    info: Option<PartialOfferInfo>,
    /// The amount that the offer held when it was made, or when its string was written.
    total_offered_amount: u64,
    /// The coin that holds what's left of the offer.
    current: Option<(Coin, Option<LineageProof>)>,
    /// Whether the terms are known to produce the offer's coin.
    is_verified: bool,
    filled_offered_amount: u64,
    filled_requested_amount: u64,
    fills: Vec<PartialOfferFillRow>,
}

enum PartialOfferSource {
    Wallet,
    App,
}

impl Sage {
    pub async fn make_partial_offer(
        &self,
        req: MakePartialOffer,
    ) -> Result<MakePartialOfferResponse> {
        self.make_partial_offer_checked(req, PartialOfferSource::Wallet)
            .await
    }

    /// App approvals cannot authorize a revocable CAT as payment. A settlement
    /// announcement for such a token does not prove that the maker was paid.
    pub async fn make_app_partial_offer(
        &self,
        req: MakePartialOffer,
    ) -> Result<MakePartialOfferResponse> {
        self.make_partial_offer_checked(req, PartialOfferSource::App)
            .await
    }

    async fn make_partial_offer_checked(
        &self,
        req: MakePartialOffer,
        source: PartialOfferSource,
    ) -> Result<MakePartialOfferResponse> {
        let wallet = self.wallet()?;
        let spends = wallet.lock_spends().await;

        let offered_asset_id = match req.offered_asset.asset_id {
            Some(asset_id) => Some(parse_token_id(&wallet, asset_id).await?),
            None => None,
        };

        let requested_asset = if let Some(asset_id) = req.requested_asset.asset_id {
            let asset_id = parse_asset_id(asset_id)?;

            let hidden_puzzle_hash = match source {
                PartialOfferSource::App => {
                    // The approval is for plain CAT consideration only. The
                    // cache lookup itself can discover a revocation address.
                    if req.requested_asset.hidden_puzzle_hash.is_some()
                        || self
                            .cache_cat(asset_id, None)
                            .await?
                            .hidden_puzzle_hash
                            .is_some()
                    {
                        return Err(Error::RevocableAppPayment);
                    }
                    None
                }
                PartialOfferSource::Wallet => {
                    let hash = super::offers::requested_cat_terms(
                        &wallet,
                        asset_id,
                        req.requested_asset.hidden_puzzle_hash,
                        req.require_explicit_terms,
                    )
                    .await?;
                    if self
                        .has_other_revocation_terms(asset_id, hash, true)
                        .await?
                    {
                        return Err(Error::OfferRevocationTerms);
                    }
                    self.cache_cat(asset_id, hash).await?;
                    hash
                }
            };

            PartialOfferAsset::Cat {
                asset_id,
                hidden_puzzle_hash,
            }
        } else {
            PartialOfferAsset::Xch
        };

        let request = PartialOfferRequest {
            offered_asset_id,
            offered_amount: parse_amount(req.offered_asset.amount)?,
            requested_asset,
            requested_amount: parse_amount(req.requested_asset.amount)?,
            min_requested_amount: req.min_requested_amount.map(parse_amount).transpose()?,
            expires_at: req.expires_at_second,
            required_fee: req.required_fee.map(parse_amount).transpose()?,
            fee: 0,
            selected_coin_ids: selectable_coin_ids(&wallet, req.coin_ids, offered_asset_id).await?,
        };

        if request
            .expires_at
            .is_some_and(|expires_at| expires_at <= unix_time())
        {
            return Err(invalid("the expiration is in the past"));
        }

        let made = build_with_fee!(self, parse_amount(req.fee)?, req.fee_per_cost, |fee| wallet
            .make_partial_offer(PartialOfferRequest {
                fee,
                ..request.clone()
            })
            .await?);

        let partial_offer = made.partial_offer;

        // A sync during coin selection must not silently change what was approved.
        if matches!(source, PartialOfferSource::App)
            && let PartialOfferAsset::Cat { asset_id, .. } = requested_asset
            && wallet
                .fetch_offer_cat_hidden_puzzle_hash(asset_id)
                .await?
                .is_some()
        {
            return Err(Error::RevocableAppPayment);
        }
        let spend_bundle = self.sign(made.coin_spends, false).await?;
        let transaction_id = spend_bundle.name();

        // The terms are saved first, since they exist nowhere else: an offer coin on chain whose
        // terms were lost could never be clawed back.
        let encoded_offer = wallet.save_partial_offer(partial_offer).await?;

        if let Err(error) = self.submit_unchecked(spend_bundle, true, &spends).await {
            // The transaction may have been saved before the failure, in which case it can
            // still create the coin, and the offer has to stay.
            if wallet
                .db
                .partial_offer_coin(partial_offer.coin.coin_id())
                .await?
                .is_none()
            {
                wallet
                    .db
                    .delete_partial_offer(partial_offer.coin.coin_id())
                    .await?;
            }

            return Err(error);
        }

        Ok(MakePartialOfferResponse {
            offer: encoded_offer,
            offer_id: hex::encode(partial_offer.coin.coin_id()),
            transaction_id: hex::encode(transaction_id),
        })
    }

    /// Fills a partial offer, from the coin that holds what's left of it now.
    pub(crate) async fn take_partial_offer(
        &self,
        wallet: &Wallet,
        req: &TakeOffer,
        _spends: &SpendGuard<'_>,
    ) -> Result<TakenOffer> {
        let bundle = decode_bundle(&req.offer)?;
        check_creation(&bundle)?;
        let fee = parse_amount(req.fee.clone())?;

        let Some(peer) = self.peer_state.lock().await.acquire_peer() else {
            return Err(Error::NoPeers);
        };

        let bundle = match resolve_partial_offer(
            &peer,
            self.network().genesis_challenge,
            *bundle.partial_offer(),
        )
        .await?
        .offer
        {
            ResolvedPartialOffer::Active(partial_offer) => {
                PartialOfferBundle::from_coin(partial_offer)
            }
            // The offer can still be filled along with the transaction that creates it.
            ResolvedPartialOffer::Unconfirmed => {
                if bundle.spend_bundle().coin_spends.is_empty() {
                    return Err(invalid("the offer hasn't been confirmed on chain yet"));
                }

                bundle
            }
            ResolvedPartialOffer::Completed => {
                return Err(invalid("the offer has already been filled"));
            }
            ResolvedPartialOffer::Cancelled => {
                return Err(invalid("the offer has been cancelled"));
            }
        };

        let partial_offer = *bundle.partial_offer();

        if Deadline::at_timestamp(partial_offer.info.expiration).has_passed(unix_time(), None) {
            return Err(Error::OfferExpired);
        }

        for (asset, is_received) in [
            (partial_offer.info.offered_asset, true),
            (partial_offer.info.requested_asset, false),
        ] {
            if let PartialOfferAsset::Cat {
                asset_id,
                hidden_puzzle_hash,
            } = asset
                && self
                    .has_other_revocation_terms(asset_id, hidden_puzzle_hash, is_received)
                    .await?
            {
                return Err(Error::OfferRevocationTerms);
            }
        }

        let amount = if let Some(amount) = req.amount.clone() {
            parse_amount(amount)?
        } else {
            partial_offer
                .max_requested_amount()
                .ok_or_else(|| invalid("the offer has nothing left to fill"))?
        };

        Ok(build_with_fee!(self, fee, req.fee_per_cost, |fee| wallet
            .take_partial_offer(&bundle, amount, fee)
            .await?))
    }

    /// Summarizes a partial offer string, with what's left of the offer on chain.
    pub(crate) async fn view_partial_offer(&self, offer: &str) -> Result<ViewOfferResponse> {
        let wallet = self.wallet()?;
        let partial_offer = decode_partial_offer_hint(offer)?;
        check_partial_terms(&partial_offer)?;
        let info = partial_offer.info;

        // The wallet's own offers are tracked in more detail than a peer can give.
        if let Some(row) = wallet
            .db
            .partial_offer_for_coin(partial_offer.coin.coin_id())
            .await?
            && row.info.is_none_or(|known| known == info)
            && row.maker_puzzle_hash == info.maker_puzzle_hash
            && row.offered_asset == info.offered_asset
            && row.requested_asset == info.requested_asset
        {
            let record = self.partial_offer_record(&wallet, row).await?;

            return Ok(ViewOfferResponse {
                offer: record.summary,
                status: record.status,
                handle_nfts: Vec::new(),
            });
        }

        let bundle = decode_bundle(offer)?;
        check_creation(&bundle)?;
        let partial_offer = *bundle.partial_offer();
        let peer = self.peer_state.lock().await.acquire_peer();

        let resolved = if let Some(peer) = peer {
            resolve_partial_offer(&peer, self.network().genesis_challenge, partial_offer).await?
        } else {
            // Without a peer, the offer is shown as its string describes it.
            PartialOfferResolution {
                offer: ResolvedPartialOffer::Active(partial_offer),
                filled_offered_amount: 0,
                filled_requested_amount: 0,
            }
        };

        let (status, current) = match resolved.offer {
            ResolvedPartialOffer::Unconfirmed => (OfferStatus::Pending, Some(partial_offer)),
            ResolvedPartialOffer::Active(current) => (OfferStatus::Active, Some(current)),
            ResolvedPartialOffer::Completed => (OfferStatus::Completed, None),
            ResolvedPartialOffer::Cancelled => (OfferStatus::Cancelled, None),
        };

        let status = if matches!(status, OfferStatus::Pending | OfferStatus::Active)
            && Deadline::at_timestamp(info.expiration).has_passed(unix_time(), None)
        {
            OfferStatus::Expired
        } else {
            status
        };

        // The fills before the string was written aren't known, so the offer is summarized
        // from the coin in the string onwards.
        let summary = self
            .partial_offer_summary(PartialOfferState {
                claw_back_coin_id: None,
                offered_asset: info.offered_asset,
                requested_asset: info.requested_asset,
                info: Some(info),
                total_offered_amount: partial_offer.coin.amount,
                current: current.map(|current| (current.coin, current.lineage_proof)),
                is_verified: true,
                filled_offered_amount: resolved.filled_offered_amount,
                filled_requested_amount: resolved.filled_requested_amount,
                fills: Vec::new(),
            })
            .await?;

        Ok(ViewOfferResponse {
            offer: summary,
            status: encode_offer_status(status),
            handle_nfts: Vec::new(),
        })
    }

    /// Fills in the terms of a partial offer that the wallet found on chain, from its offer
    /// string. The wallet can't find an offer's coin from the string alone, so the coin has to
    /// be synced first.
    pub(crate) async fn import_partial_offer(&self, offer: &str) -> Result<ImportOfferResponse> {
        let wallet = self.wallet()?;
        let partial_offer = decode_partial_offer_hint(offer)?;
        check_partial_terms(&partial_offer)?;
        let info = partial_offer.info;

        if !wallet
            .db
            .is_custody_p2_puzzle_hash(info.maker_puzzle_hash)
            .await?
        {
            return Err(Error::Wallet(WalletError::CannotImportOffer));
        }

        let Some(row) = wallet
            .db
            .partial_offer_for_coin(partial_offer.coin.coin_id())
            .await?
        else {
            return Err(invalid(
                "the offer's coin hasn't been found on chain by this wallet yet",
            ));
        };

        if row.maker_puzzle_hash != info.maker_puzzle_hash
            || row.offered_asset != info.offered_asset
            || row.requested_asset != info.requested_asset
            || row.info.is_some_and(|known| known != info)
        {
            return Err(invalid("the offer doesn't match the one on chain"));
        }

        let response = ImportOfferResponse {
            offer_id: hex::encode(row.offer_id),
        };

        if row.info.is_some() {
            return Ok(response);
        }

        let mut tx = wallet.db.tx().await?;

        // The string may describe an earlier coin of the offer than the one that holds its
        // funds now, which is the one that the terms have to produce.
        let encoded_offer = if let Some(coin_id) = row.coin_id {
            // The coin may still be on its way after a resync, and the string is written from it.
            let Some((coin, lineage_proof)) = wallet.db.partial_offer_coin(coin_id).await? else {
                return Err(invalid(
                    "the offer's coin hasn't been found on chain by this wallet yet",
                ));
            };

            if coin.puzzle_hash != info.puzzle_hash() {
                return Err(invalid("the offer doesn't match the one on chain"));
            }

            tx.insert_partial_offer_p2_puzzle(&info).await?;
            tx.update_coin(
                coin_id,
                asset_hash(info.offered_asset),
                info.p2_puzzle_hash(),
            )
            .await?;

            Some(encode_partial_offer_coin(PartialOffer::new(
                coin,
                lineage_proof,
                info,
            ))?)
        } else {
            None
        };

        tx.set_partial_offer_info(row.offer_id, &info, encoded_offer)
            .await?;

        tx.commit().await?;

        Ok(response)
    }

    /// The coin to claw back in order to cancel a partial offer.
    pub(crate) fn partial_offer_cancel_coin(row: &PartialOfferRow) -> Result<Bytes32> {
        if row.status == OfferStatus::Pending {
            return Err(Error::OfferPending(row.offer_id));
        }

        let Some(coin_id) = row.coin_id else {
            return Err(invalid("the offer has no funds left to reclaim"));
        };

        if row.info.is_none() {
            return Err(invalid(
                "the terms of the offer aren't known, so it has to be imported first",
            ));
        }

        Ok(coin_id)
    }

    pub(crate) async fn partial_offer_record(
        &self,
        wallet: &Wallet,
        row: PartialOfferRow,
    ) -> Result<OfferRecord> {
        let fills = wallet.db.partial_offer_fills(row.offer_id).await?;

        let current = if let Some(coin_id) = row.coin_id {
            wallet.db.partial_offer_coin(coin_id).await?
        } else {
            None
        };

        let is_verified = match (&row.info, &current) {
            (Some(info), Some((coin, _))) => info.puzzle_hash() == coin.puzzle_hash,
            // Once the funds have left, the terms are only known if a fill revealed them or
            // this wallet made the offer.
            (Some(_), None) => true,
            (None, _) => false,
        };

        let summary = self
            .partial_offer_summary(PartialOfferState {
                claw_back_coin_id: row.claw_back_coin_id,
                offered_asset: row.offered_asset,
                requested_asset: row.requested_asset,
                info: row.info,
                total_offered_amount: row.initial_amount,
                current,
                is_verified,
                filled_offered_amount: fills.iter().map(|fill| fill.offered_amount).sum(),
                filled_requested_amount: fills.iter().map(|fill| fill.requested_amount).sum(),
                fills,
            })
            .await?;

        Ok(OfferRecord {
            offer_id: hex::encode(row.offer_id),
            offer: row.encoded_offer.unwrap_or_default(),
            kind: OfferKind::Partial,
            status: encode_offer_status(row.status),
            creation_timestamp: row.inserted_timestamp,
            summary,
            reserved_coins: false,
        })
    }

    async fn partial_offer_summary(&self, state: PartialOfferState) -> Result<OfferSummary> {
        let info = state.info.filter(|_| state.is_verified);

        let current = state
            .current
            .zip(info)
            .map(|((coin, lineage_proof), info)| PartialOffer::new(coin, lineage_proof, info));

        let total_requested_amount = info
            .and_then(|info| info.requested_amount(state.total_offered_amount))
            .unwrap_or(0);

        Ok(OfferSummary {
            fee: Amount::u64(0),
            maker: vec![
                // The offered asset is read from the coin itself.
                self.partial_offer_asset(state.offered_asset, state.total_offered_amount, true)
                    .await?,
            ],
            taker: vec![
                self.partial_offer_asset(
                    // Until the terms are known, the requested asset is only what the coin's
                    // memos claim, which mustn't be cached as the CAT's hidden puzzle hash.
                    match state.requested_asset {
                        PartialOfferAsset::Cat { asset_id, .. } if !state.is_verified => {
                            PartialOfferAsset::Cat {
                                asset_id,
                                hidden_puzzle_hash: None,
                            }
                        }
                        asset => asset,
                    },
                    total_requested_amount,
                    state.is_verified,
                )
                .await?,
            ],
            expiration_height: None,
            expiration_timestamp: info.and_then(|info| info.expiration),
            partial: Some(PartialOfferSummary {
                claw_back_coin_id: state.claw_back_coin_id.map(hex::encode),
                coin_id: state.current.map(|(coin, _)| hex::encode(coin.coin_id())),
                is_verified: state.is_verified,
                total_offered_amount: Amount::u64(state.total_offered_amount),
                remaining_offered_amount: Amount::u64(
                    state.current.map_or(0, |(coin, _)| coin.amount),
                ),
                filled_offered_amount: Amount::u64(state.filled_offered_amount),
                filled_requested_amount: Amount::u64(state.filled_requested_amount),
                remaining_requested_amount: info.map(|_| {
                    Amount::u64(
                        current
                            .and_then(|current| current.max_requested_amount())
                            .unwrap_or(0),
                    )
                }),
                min_requested_amount: info.map(|info| Amount::u64(info.min_requested_amount.get())),
                required_fee: info.map(|info| Amount::u64(info.required_fee.unwrap_or(0))),
                price_numerator: info.map(|info| Amount::u64(info.price.price_precision.get())),
                price_denominator: info.map(|info| Amount::u64(info.price.precision.get())),
                fills: state
                    .fills
                    .into_iter()
                    .map(|fill| PartialOfferFill {
                        coin_id: hex::encode(fill.coin_id),
                        requested_amount: Amount::u64(fill.requested_amount),
                        offered_amount: Amount::u64(fill.offered_amount),
                        height: fill.height,
                        timestamp: fill.timestamp,
                    })
                    .collect(),
            }),
        })
    }

    /// Describes an asset of a partial offer. Unless the offer's terms are verified, the asset
    /// is only what the coin's memos claim.
    async fn partial_offer_asset(
        &self,
        asset: PartialOfferAsset,
        amount: u64,
        is_verified: bool,
    ) -> Result<OfferAsset> {
        let asset = match asset {
            PartialOfferAsset::Xch => {
                let wallet = self.wallet()?;

                wallet
                    .db
                    .asset(Bytes32::default())
                    .await?
                    .ok_or(Error::Wallet(WalletError::MissingAsset(Bytes32::default())))?
            }
            PartialOfferAsset::Cat {
                asset_id,
                hidden_puzzle_hash,
            } => {
                let mut asset = self.cache_cat(asset_id, hidden_puzzle_hash).await?;

                // What the wallet has saved for the CAT can differ from the offer, which is
                // what decides whether the CAT that's traded is revocable.
                if is_verified {
                    asset.hidden_puzzle_hash = hidden_puzzle_hash;
                }

                asset
            }
        };

        Ok(OfferAsset {
            amount: Amount::u64(amount),
            royalty: Amount::u64(0),
            asset: self.encode_asset(asset)?,
            nft_royalty: None,
            option_assets: None,
            nft_metadata_updater_kind: None,
        })
    }
}
