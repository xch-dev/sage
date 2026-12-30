use chia_wallet_sdk::{
    driver::{coin_amount, decode_offer, encode_offer},
    prelude::*,
};
use futures_util::TryStreamExt;
use indexmap::IndexMap;
use sage_api::{
    Amount, CancelOffer, CancelOfferResponse, CancelOffers, CancelOffersResponse, CombineOffers,
    CombineOffersResponse, DeleteOffer, DeleteOfferResponse, GetNftMetadataUpdater,
    GetNftMetadataUpdaterResponse, GetOffer, GetOfferResponse, GetOffers, GetOffersForAsset,
    GetOffersForAssetResponse, GetOffersResponse, ImportOffer, ImportOfferResponse, MakeOffer,
    MakeOfferResponse, NftRoyalty, OfferAmount, OfferAsset, OfferFindSide, OfferHandleStatus,
    OfferKind, OfferRecord, OfferSortMode, OfferSummary, OptionAssets, TakeOffer,
    TakeOfferResponse, ViewOffer, ViewOfferResponse,
};
use sage_database::{
    AssetKind, NftOfferInfo, NftUpdaterKind, OfferListRow, OfferRow, OfferSearchSide,
    OfferSortColumn, OfferStatus, OfferedAsset, OffersPageParams,
};
use sage_wallet::{
    Offered, PendingVaultSpend, PreSplitOffer, Requested, RequestedCat, SpendGuard, TakenOffer,
    Wallet, WalletError, WalletKind, check_usual_conditions, combine_offers, offer_royalty_amounts,
    parse_offer, sort_offer,
};
use tracing::{debug, warn};

use crate::{
    ConfirmationInfo, Deadline, Error, Result, Sage, SpendOrigin, amounts_with_royalty_cats,
    build_with_fee, check_requested_singletons, decode_offer_status, encode_nft_updater_kind,
    encode_offer_status, is_partial_offer, json_bundle, offer_expiration, offered_option_info,
    parse_amount, parse_asset_id, parse_coin_ids, parse_did_id, parse_hash, parse_nft_id,
    parse_offer_id, parse_option_id, parse_token_id, requested_option_info, selectable_coin_ids,
    unix_time,
};

/// The royalties a [`MakeOffer`] pays on top of the offered amounts, in mojos: XCH, then CATs by
/// hex asset id.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MakeOfferRoyalties {
    pub xch: u64,
    pub cats: IndexMap<String, u64>,
}

/// Adds one leg's amount to an asset's offer total. A sum that doesn't fit in a `u64` is refused,
/// since wrapping would offer or request less than was asked for.
fn add_offer_amount(total: &mut u64, amount: u64) -> Result<()> {
    *total = total.checked_add(amount).ok_or_else(|| {
        Error::InvalidAmount("the amounts for one asset add up to more than a u64".to_string())
    })?;
    Ok(())
}

/// The royalties an offer of `offered` for `requested` pays on top of the offered XCH and CATs.
fn make_offer_royalties(offered: &Offered, requested: &Requested) -> Result<MakeOfferRoyalties> {
    let royalties = offer_royalty_amounts(offered, requested)?;

    Ok(MakeOfferRoyalties {
        xch: coin_amount(royalties.xch)?,
        cats: royalties
            .cats
            .into_iter()
            .filter(|(_, amount)| *amount > 0)
            .map(|(asset_id, amount)| Ok((hex::encode(asset_id), coin_amount(amount)?)))
            .collect::<Result<_>>()?,
    })
}

/// How long a vault's offers can be taken for by default, in seconds.
const VAULT_OFFER_DURATION: u64 = 7 * 24 * 60 * 60;

/// An offer that's ready to be saved to the wallet.
#[derive(Debug, Clone)]
struct PreparedOffer {
    row: OfferRow,
    coin_ids: Vec<Bytes32>,
    assets: Vec<AssetToOffer>,
}

#[derive(Debug, Clone)]
struct AssetToOffer {
    offer_id: Bytes32,
    asset_id: Bytes32,
    amount: u64,
    royalty: u64,
    is_requested: bool,
}

/// An approval without a hidden puzzle hash must never pick up newly learned terms.
pub(super) async fn requested_cat_terms(
    wallet: &Wallet,
    asset_id: Bytes32,
    hidden_puzzle_hash: Option<String>,
    require_explicit_terms: bool,
) -> Result<Option<Bytes32>> {
    if let Some(hash) = hidden_puzzle_hash {
        return Ok(Some(parse_hash(hash)?));
    }
    let known = wallet.fetch_offer_cat_hidden_puzzle_hash(asset_id).await?;
    if require_explicit_terms && known.is_some() {
        return Err(Error::OfferRevocationTerms);
    }
    Ok(known)
}

impl Sage {
    pub async fn make_offer(&self, req: MakeOffer) -> Result<MakeOfferResponse> {
        Box::pin(self.make_offer_checked(req, None)).await
    }

    /// Makes the offer only if the royalties it pays on top of the offered XCH and CATs are
    /// `expected`, as returned by [`Sage::make_offer_royalties`] when the offer was approved. They
    /// are checked against the same lookup the offer is built from.
    pub async fn make_offer_with_royalties(
        &self,
        req: MakeOffer,
        expected: &MakeOfferRoyalties,
    ) -> Result<MakeOfferResponse> {
        Box::pin(self.make_offer_checked(req, Some(expected))).await
    }

    /// When an offer expires, given what was asked for. A vault's offers expire by default, since
    /// one that's taken while the vault is being recovered moves the vault, which holds that up.
    pub fn offer_expiration(
        &self,
        expires_at_second: Option<u64>,
        never_expires: bool,
    ) -> Result<Option<u64>> {
        if expires_at_second.is_some()
            || never_expires
            || !matches!(self.wallet()?.kind, WalletKind::Vault { .. })
        {
            return Ok(expires_at_second);
        }

        Ok(Some(unix_time() + VAULT_OFFER_DURATION))
    }

    /// Whether making an offer first sets coins aside for it, given what was asked for. Only vaults
    /// do that.
    pub async fn reserves_offer_coins(&self, requested: Option<bool>) -> Result<bool> {
        Ok(self.wallet()?.reserves_offer_coins(requested).await?)
    }

    async fn make_offer_checked(
        &self,
        req: MakeOffer,
        expected_royalties: Option<&MakeOfferRoyalties>,
    ) -> Result<MakeOfferResponse> {
        let wallet = self.wallet()?;
        let spends = wallet.lock_spends().await;
        let expires_at_second =
            self.offer_expiration(req.expires_at_second, req.never_expires.unwrap_or(false))?;
        let MakeOffer {
            auto_import,
            pre_split_fee_per_cost,
            reserve_coins,
            ..
        } = req;
        let pre_split_fee = req.pre_split_fee.clone();

        // An offer that has already expired can't be taken, so it isn't worth signing. This is
        // checked here rather than only by callers, since time passes while the user approves.
        if expires_at_second.is_some_and(|expires_at| expires_at <= unix_time()) {
            return Err(Error::OfferExpirationInPast);
        }

        let (offered, requested, info) = self.make_offer_assets(&wallet, req).await?;

        if let Some(expected) = expected_royalties
            && make_offer_royalties(&offered, &requested)? != *expected
        {
            return Err(Error::OfferRoyaltiesChanged);
        }

        // If this vault now requires a separate transaction, get approval for it first.
        let resolved = wallet.reserves_offer_coins(reserve_coins).await?;
        if reserve_coins.is_some_and(|approved| approved != resolved) {
            return Err(Error::OfferReservationChanged);
        }
        let reserve_coins = resolved;
        let agg_sig_constants = AggSigConstants::new(self.network().agg_sig_me());

        let PreSplitOffer {
            offer,
            split_coin_spends,
        } = if reserve_coins {
            let reserve_fee = pre_split_fee
                .map(parse_amount)
                .transpose()?
                .unwrap_or_default();

            build_with_fee!(self, reserve_fee, pre_split_fee_per_cost, |fee| wallet
                .make_reserved_offer(
                    offered.clone(),
                    requested.clone(),
                    expires_at_second,
                    fee,
                    &agg_sig_constants,
                )
                .await?)
        } else if let Some(split_fee) = pre_split_fee {
            build_with_fee!(
                self,
                parse_amount(split_fee)?,
                pre_split_fee_per_cost,
                |fee| wallet
                    .make_pre_split_offer(
                        offered.clone(),
                        requested.clone(),
                        expires_at_second,
                        fee,
                    )
                    .await?
            )
        } else {
            PreSplitOffer {
                offer: wallet
                    .make_offer(offered, requested, expires_at_second)
                    .await?,
                split_coin_spends: None,
            }
        };

        let offer = if reserve_coins {
            offer
        } else {
            let origin = if expires_at_second.is_some() {
                SpendOrigin::Sage
            } else {
                SpendOrigin::LastingOffer
            };

            self.sign_from(offer.coin_spends, false, origin).await?
        };

        let encoded_offer = encode_offer(&offer)?;

        let pre_split_transaction_id = if let Some(coin_spends) = split_coin_spends {
            let split = if reserve_coins {
                let origin = SpendOrigin::Sage;
                self.sign_vault_transaction(&wallet, coin_spends, false, origin, &offer.coin_spends)
                    .await?
            } else {
                self.sign(coin_spends, false).await?
            };
            let transaction_id = split.name();

            // The offer has to be saved to keep the split coins from being spent on something
            // else, but they only become known to the wallet once the split is submitted. So the
            // lookups that can fail, which may reach the network, are done first, leaving only
            // the database writes for afterwards.
            let prepared = self.prepare_offer_import(encoded_offer.clone()).await?;

            self.submit_unchecked(split, true, &spends).await?;

            if let Some(prepared) = prepared {
                self.insert_offer(prepared, OfferStatus::Pending, &spends)
                    .await?;
            }

            Some(hex::encode(transaction_id))
        } else {
            // What a vault signs is compared with its other offers, so they have to be known.
            if auto_import || wallet.kind.launcher_id().is_some() {
                self.save_offer(encoded_offer.clone(), &spends).await?;
            }

            None
        };

        // Creating the offer commits to the receive address, since anyone can take it.
        self.record_handle_sends(&info.handle_sends).await;

        Ok(MakeOfferResponse {
            offer: encoded_offer,
            offer_id: hex::encode(sort_offer(offer).name()),
            reserved_coins: reserve_coins,
            pre_split_transaction_id,
        })
    }

    /// The royalties that [`Sage::make_offer`] would pay on top of the offered XCH and CATs for
    /// this request, from the same NFT lookup and royalty math, so they can be approved first.
    pub async fn make_offer_royalties(&self, req: MakeOffer) -> Result<MakeOfferRoyalties> {
        let wallet = self.wallet()?;
        let (offered, requested, _info) = self.make_offer_assets(&wallet, req).await?;
        make_offer_royalties(&offered, &requested)
    }

    /// Parses and looks up a [`MakeOffer`] request's assets, as [`Sage::make_offer`] spends them.
    async fn make_offer_assets(
        &self,
        wallet: &Wallet,
        req: MakeOffer,
    ) -> Result<(Offered, Requested, ConfirmationInfo)> {
        let selected_coin_ids = parse_coin_ids(req.coin_ids.unwrap_or_default())?;

        let mut info = ConfirmationInfo::default();
        let p2_puzzle_hash = if let Some(address) = &req.receive_address {
            Some(
                self.resolve_recipient(address, &req.confirmed_handles, &mut info)
                    .await?,
            )
        } else {
            None
        };

        let mut offered = Offered {
            fee: parse_amount(req.fee)?,
            p2_puzzle_hash,
            selected_coin_ids,
            ..Default::default()
        };

        for OfferAmount {
            asset_id,
            amount: raw_amount,
            hidden_puzzle_hash: _, // We ignore this since we already have it
        } in req.offered_assets
        {
            let amount = parse_amount(raw_amount.clone())?;

            if let Some(asset_id) = asset_id {
                if parse_asset_id(asset_id.clone()).is_ok() {
                    let asset_id = parse_token_id(wallet, asset_id).await?;
                    add_offer_amount(offered.cats.entry(asset_id).or_insert(0), amount)?;
                } else if let Ok(nft_id) = parse_nft_id(asset_id.clone()) {
                    if amount != 1 {
                        return Err(Error::InvalidAmount(raw_amount.to_string()));
                    }

                    offered.nfts.push(nft_id);
                } else if let Ok(option_id) = parse_option_id(asset_id.clone()) {
                    if amount != 1 {
                        return Err(Error::InvalidAmount(raw_amount.to_string()));
                    }

                    offered.options.push(option_id);
                } else {
                    return Err(Error::InvalidAssetId(asset_id));
                }
            } else {
                add_offer_amount(&mut offered.xch, amount)?;
            }
        }

        let has_offered_assets = offered.xch > 0
            || !offered.cats.is_empty()
            || !offered.nfts.is_empty()
            || !offered.options.is_empty();

        if !has_offered_assets && offered.fee == 0 {
            return Err(Error::InvalidAmount(
                "A request-only offer requires a network fee.".to_string(),
            ));
        }

        let mut requested = Requested::default();
        let mut peer = None;

        for OfferAmount {
            asset_id,
            hidden_puzzle_hash,
            amount: raw_amount,
        } in req.requested_assets
        {
            let amount = parse_amount(raw_amount.clone())?;

            if let Some(asset_id) = asset_id {
                if let Ok(asset_id) = parse_asset_id(asset_id.clone()) {
                    let hidden_puzzle_hash = requested_cat_terms(
                        wallet,
                        asset_id,
                        hidden_puzzle_hash,
                        req.require_explicit_terms,
                    )
                    .await?;

                    if self
                        .has_other_revocation_terms(asset_id, hidden_puzzle_hash, true)
                        .await?
                    {
                        return Err(Error::OfferRevocationTerms);
                    }

                    let requested_cat = requested.cats.entry(asset_id).or_insert(RequestedCat {
                        amount: 0,
                        hidden_puzzle_hash,
                    });
                    if requested_cat.hidden_puzzle_hash != hidden_puzzle_hash {
                        return Err(Error::OfferRevocationTerms);
                    }
                    add_offer_amount(&mut requested_cat.amount, amount)?;
                } else if let Ok(nft_id) = parse_nft_id(asset_id.clone()) {
                    if amount != 1 {
                        return Err(Error::InvalidAmount(raw_amount.to_string()));
                    }

                    if peer.is_none() {
                        peer = self.peer_state.lock().await.acquire_peer();
                    }

                    let Some(requested_nft) =
                        wallet.fetch_offer_nft_info(peer.as_ref(), nft_id).await?
                    else {
                        return Err(Error::CouldNotFetchNft(nft_id));
                    };

                    requested.nfts.insert(nft_id, requested_nft);
                } else if let Ok(option_id) = parse_option_id(asset_id.clone()) {
                    if amount != 1 {
                        return Err(Error::InvalidAmount(raw_amount.to_string()));
                    }
                    if peer.is_none() {
                        peer = self.peer_state.lock().await.acquire_peer();
                    }

                    let Some(requested_option) = wallet
                        .fetch_offer_option_info(peer.as_ref(), option_id)
                        .await?
                    else {
                        return Err(Error::CouldNotFetchOption(option_id));
                    };

                    requested.options.insert(option_id, requested_option);
                } else {
                    return Err(Error::InvalidAssetId(asset_id));
                }
            } else {
                add_offer_amount(&mut requested.xch, amount)?;
            }
        }

        self.check_received_options(
            requested
                .options
                .iter()
                .map(|(&id, &info)| (id, info))
                .collect(),
        )
        .await?;

        Ok((offered, requested, info))
    }

    pub async fn take_offer(&self, req: TakeOffer) -> Result<TakeOfferResponse> {
        let wallet = self.wallet()?;
        let spends = wallet.lock_spends().await;

        if is_partial_offer(&req.offer) {
            let taken = self.take_partial_offer(&wallet, &req, &spends).await?;
            return Box::pin(self.finish_take_offer(taken, req.auto_submit, &spends)).await;
        }

        if req.amount.is_some() {
            return Err(Error::InvalidAmount(
                "only a partial offer can be taken in part".to_string(),
            ));
        }

        let offer = decode_offer(&req.offer)?;
        let fee = parse_amount(req.fee)?;

        // An expired offer can't be included in a block, so it isn't signed. Its status when it
        // was viewed may be out of date by now.
        if self
            .deadline_has_passed(Deadline::of_spends(&offer.coin_spends))
            .await
        {
            return Err(Error::OfferExpired);
        }

        // The handle NFTs are checked right before the offer is taken, rather than relying
        // on the check made when it was viewed.
        if let Some(handle_nft) = self
            .check_offer_handle_nfts(&offer)
            .await?
            .into_iter()
            .find(|handle_nft| {
                matches!(
                    handle_nft.status,
                    OfferHandleStatus::PendingTransfer | OfferHandleStatus::Unavailable
                )
            })
        {
            return Err(Error::OfferHandleNft(
                handle_nft
                    .reason
                    .unwrap_or_else(|| handle_nft.handle.clone()),
            ));
        }

        let parsed = parse_offer(&mut SpendContext::new(), &offer)?;
        check_requested_singletons(&parsed)?;

        for &asset_id in parsed.asset_info().cats() {
            let hidden_puzzle_hash = parsed
                .asset_info()
                .cat(asset_id)
                .and_then(|cat| cat.hidden_puzzle_hash);
            let is_received = !parsed.requested_payments().cats.contains_key(&asset_id);

            if self
                .has_other_revocation_terms(asset_id, hidden_puzzle_hash, is_received)
                .await?
            {
                return Err(Error::OfferRevocationTerms);
            }
        }

        // The offered options are checked again as well.
        self.check_received_options(
            parsed
                .offered_coins()
                .options
                .iter()
                .map(|(&launcher_id, option)| (launcher_id, offered_option_info(option)))
                .collect(),
        )
        .await?;

        let taken = build_with_fee!(self, fee, req.fee_per_cost, |fee| wallet
            .take_offer(offer.clone(), fee)
            .await?);

        Box::pin(self.finish_take_offer(taken, req.auto_submit, &spends)).await
    }

    /// Signs the wallet's side of a taken offer and combines it with the offer.
    async fn finish_take_offer(
        &self,
        taken: TakenOffer,
        auto_submit: bool,
        spends: &SpendGuard<'_>,
    ) -> Result<TakeOfferResponse> {
        let TakenOffer {
            offer,
            spend_bundle,
        } = taken;

        // Whether a vault's side is fine can depend on the other one, such as if that has the fee.
        // The offer already has the signatures for it.
        let is_vault = self.wallet()?.kind.launcher_id().is_some();
        let mut coin_spends = spend_bundle.coin_spends.clone();

        if is_vault {
            coin_spends.extend_from_slice(&offer.spend_bundle().coin_spends);
        }

        let signature = self.sign(coin_spends, is_vault).await?.aggregated_signature;
        let spend_bundle = offer.take(SpendBundle::new(spend_bundle.coin_spends, signature));

        // Checked again now that the offer is ready to submit, since it was checked before
        // network requests and coin selection, which can take a while.
        if self
            .deadline_has_passed(Deadline::of_spends(&spend_bundle.coin_spends))
            .await
        {
            return Err(Error::OfferExpired);
        }

        debug!(
            "{}",
            serde_json::to_string(&json_bundle(&spend_bundle)).expect("msg")
        );

        if auto_submit {
            self.submit_unchecked(spend_bundle.clone(), true, spends)
                .await?;
        } else {
            self.wallet()?
                .hold_signed_transaction(&spend_bundle)
                .await?;
        }

        let json_bundle = json_bundle(&spend_bundle);
        let transaction_id = hex::encode(spend_bundle.name());

        Ok(TakeOfferResponse {
            summary: self
                .summarize(spend_bundle.coin_spends, ConfirmationInfo::default())
                .await?,
            spend_bundle: json_bundle,
            transaction_id,
        })
    }

    /// Makes sure an NFT in an offer has its on-chain info saved, so the offer summary can
    /// show whether it's mutable. The info is fetched from the network rather than taken
    /// from the offer, since whoever made the offer controls what it claims about NFTs
    /// they request. If it can't be fetched, the NFT is reported as unknown.
    async fn ensure_offer_nft_info(&self, wallet: &Wallet, launcher_id: Bytes32) -> Result<()> {
        if wallet.db.offer_nft_info(launcher_id).await?.is_some() {
            return Ok(());
        }

        let Some(peer) = self.peer_state.lock().await.acquire_peer() else {
            return Ok(());
        };

        if let Err(error) = wallet.fetch_offer_nft_info(Some(&peer), launcher_id).await {
            warn!("Failed to fetch info for NFT {launcher_id} in offer: {error}");
        }

        Ok(())
    }

    /// Looks up an NFT's metadata updater, fetching it from the network. Like requesting an
    /// NFT in an offer, this saves the NFT's on-chain info to the wallet database.
    pub async fn get_nft_metadata_updater(
        &self,
        req: GetNftMetadataUpdater,
    ) -> Result<GetNftMetadataUpdaterResponse> {
        let wallet = self.wallet()?;
        let nft_id = parse_nft_id(req.nft_id)?;

        // This is the same lookup used when requesting an NFT in an offer, which also
        // saves the NFT's info. Without a peer, it falls back to what's already saved.
        let peer = self.peer_state.lock().await.acquire_peer();
        let info = wallet.fetch_offer_nft_info(peer.as_ref(), nft_id).await?;

        let name = if info.is_some() {
            wallet.db.asset(nft_id).await?.and_then(|asset| asset.name)
        } else {
            None
        };

        Ok(GetNftMetadataUpdaterResponse {
            metadata_updater_kind: info
                .map(|info| encode_nft_updater_kind(info.metadata_updater_kind())),
            name,
        })
    }

    pub async fn view_offer(&self, req: ViewOffer) -> Result<ViewOfferResponse> {
        if is_partial_offer(&req.offer) {
            return self.view_partial_offer(&req.offer).await;
        }

        let spend_bundle = decode_offer(&req.offer)?;
        let handle_nfts = self.check_offer_handle_nfts(&spend_bundle).await?;
        let (offer, status) = self.summarize_offer(spend_bundle).await?;

        Ok(ViewOfferResponse {
            offer,
            handle_nfts,
            status: encode_offer_status(status),
        })
    }

    pub async fn import_offer(&self, req: ImportOffer) -> Result<ImportOfferResponse> {
        if is_partial_offer(&req.offer) {
            return self.import_partial_offer(&req.offer).await;
        }

        let offer_id = sort_offer(decode_offer(&req.offer)?).name();

        // Saving the offer locks its coins, which mustn't happen to a coin that another
        // request has selected for a transaction it hasn't submitted yet.
        let wallet = self.wallet()?;
        let spends = wallet.lock_spends().await;

        self.save_offer(req.offer, &spends).await?;

        Ok(ImportOfferResponse {
            offer_id: hex::encode(offer_id),
        })
    }

    /// Saves an offer to the wallet as active, unless it's already there.
    async fn save_offer(&self, encoded_offer: String, spends: &SpendGuard<'_>) -> Result<()> {
        if let Some(prepared) = self.prepare_offer_import(encoded_offer).await? {
            self.insert_offer(prepared, OfferStatus::Active, spends)
                .await?;
        }

        Ok(())
    }

    /// Looks up everything needed to save an offer to the wallet, which is done separately so
    /// that nothing can fail between submitting a transaction the offer depends on and saving
    /// it. Returns `None` if the offer has already been imported.
    async fn prepare_offer_import(&self, encoded_offer: String) -> Result<Option<PreparedOffer>> {
        let wallet = self.wallet()?;
        let spend_bundle = sort_offer(decode_offer(&encoded_offer)?);
        let offer_id = spend_bundle.name();

        if wallet.db.offer(offer_id).await?.is_some() {
            return Ok(None);
        }

        let mut ctx = SpendContext::new();
        let offer = parse_offer(&mut ctx, &spend_bundle)?;
        check_usual_conditions(&spend_bundle.coin_spends)?;
        check_requested_singletons(&offer)?;
        let mut coin_ids = Vec::new();

        for coin_spend in offer.cancellable_coin_spends()? {
            // The vault itself isn't locked by an offer.
            if !wallet.is_vault_coin(coin_spend.coin).await? {
                coin_ids.push(coin_spend.coin.coin_id());
            }
        }

        let status = offer_expiration(&mut ctx, &offer)?;

        let offered_royalties = offer.offered_royalty_amounts()?;
        let requested_royalties = offer.requested_royalty_amounts()?;
        let offered_amounts =
            amounts_with_royalty_cats(offer.offered_coins().amounts(), &offered_royalties);
        let requested_amounts =
            amounts_with_royalty_cats(offer.requested_payments().amounts(), &requested_royalties);

        let mut cat_rows = Vec::new();
        let mut nft_rows = Vec::new();
        let mut option_rows = Vec::new();

        // Validate all CAT totals before a lookup can send any of their IDs to Dexie.
        for (is_requested, amounts, royalties) in [
            (false, &offered_amounts, &offered_royalties),
            (true, &requested_amounts, &requested_royalties),
        ] {
            for (&asset_id, &amount) in &amounts.cats {
                cat_rows.push(AssetToOffer {
                    offer_id,
                    is_requested,
                    asset_id,
                    amount: coin_amount(amount)?,
                    royalty: coin_amount(royalties.cats.get(&asset_id).copied().unwrap_or(0))?,
                });
            }
        }

        for nft in offer.offered_coins().nfts.values() {
            self.ensure_offer_nft_info(&wallet, nft.info.launcher_id)
                .await?;

            nft_rows.push(AssetToOffer {
                offer_id,
                is_requested: false,
                asset_id: nft.info.launcher_id,
                amount: nft.coin.amount,
                royalty: nft.info.royalty_basis_points as u64,
            });
        }

        for option in offer.offered_coins().options.values() {
            self.offer_option(option.info.launcher_id, offered_option_info(option))
                .await?;

            option_rows.push(AssetToOffer {
                offer_id,
                is_requested: false,
                asset_id: option.info.launcher_id,
                amount: option.coin.amount,
                royalty: 0,
            });
        }

        self.cache_offer_cats(&wallet.db, offer.asset_info(), requested_amounts.cats)
            .try_for_each(|_| async { Ok(()) })
            .await?;

        for &launcher_id in offer.requested_payments().nfts.keys() {
            let nft = offer
                .asset_info()
                .nft(launcher_id)
                .ok_or(DriverError::MissingAssetInfo)?;

            self.cache_nft(
                &ctx,
                launcher_id,
                nft.metadata.ptr(),
                nft.metadata_updater_puzzle_hash,
                &mut ConfirmationInfo::default(),
            )
            .await?;

            self.ensure_offer_nft_info(&wallet, launcher_id).await?;

            nft_rows.push(AssetToOffer {
                offer_id,
                is_requested: true,
                asset_id: launcher_id,
                amount: 0,
                royalty: nft.royalty_basis_points as u64,
            });
        }

        for &launcher_id in offer.requested_payments().options.keys() {
            self.offer_option(launcher_id, requested_option_info(&offer, launcher_id)?)
                .await?;

            nft_rows.push(AssetToOffer {
                offer_id,
                is_requested: true,
                asset_id: launcher_id,
                amount: 0,
                royalty: 0,
            });
        }

        let mut assets = Vec::new();

        if offered_amounts.xch > 0 || offered_royalties.xch > 0 {
            assets.push(AssetToOffer {
                offer_id,
                is_requested: false,
                asset_id: Bytes32::default(),
                amount: coin_amount(offered_amounts.xch)?,
                royalty: coin_amount(offered_royalties.xch)?,
            });
        }

        if requested_amounts.xch > 0 || requested_royalties.xch > 0 {
            assets.push(AssetToOffer {
                offer_id,
                is_requested: true,
                asset_id: Bytes32::default(),
                amount: coin_amount(requested_amounts.xch)?,
                royalty: coin_amount(requested_royalties.xch)?,
            });
        }

        assets.extend(cat_rows);
        assets.extend(nft_rows);
        assets.extend(option_rows);

        Ok(Some(PreparedOffer {
            row: OfferRow {
                offer_id,
                encoded_offer,
                expiration_height: status.expiration_height,
                expiration_timestamp: status.expiration_timestamp,
                fee: offer.offered_coins().fee,
                status: OfferStatus::Active,
                inserted_timestamp: 0,
            },
            coin_ids,
            assets,
        }))
    }

    async fn insert_offer(
        &self,
        prepared: PreparedOffer,
        status: OfferStatus,
        _spends: &SpendGuard<'_>,
    ) -> Result<()> {
        let wallet = self.wallet()?;
        let offer_id = prepared.row.offer_id;

        let inserted_timestamp = unix_time();

        let mut tx = wallet.db.tx().await?;

        tx.insert_offer(OfferRow {
            status,
            inserted_timestamp,
            ..prepared.row
        })
        .await?;

        for coin_id in prepared.coin_ids {
            if !tx.is_known_coin(coin_id).await? {
                return Err(Error::Wallet(WalletError::CannotImportOffer));
            }

            tx.insert_offered_coin(offer_id, coin_id).await?;
        }

        for row in prepared.assets {
            tx.insert_offer_asset(
                row.offer_id,
                row.asset_id,
                row.amount,
                row.royalty,
                row.is_requested,
            )
            .await?;
        }

        tx.commit().await?;

        Ok(())
    }

    pub fn combine_offers(&self, req: CombineOffers) -> Result<CombineOffersResponse> {
        // A partial offer is filled by an amount, so it can't be part of an offer that's taken
        // all at once.
        if req.offers.iter().any(|offer| is_partial_offer(offer)) {
            return Err(Error::Wallet(WalletError::InvalidPartialOffer(
                "partial offers can't be combined",
            )));
        }

        let offers = req
            .offers
            .iter()
            .map(|offer| Ok(decode_offer(offer)?))
            .collect::<Result<Vec<_>>>()?;

        Ok(CombineOffersResponse {
            offer: encode_offer(&combine_offers(&offers)?)?,
        })
    }

    pub async fn get_offers(&self, req: GetOffers) -> Result<GetOffersResponse> {
        let wallet = self.wallet()?;

        let find_text = req
            .find_value
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_string);
        let find_id = find_text.clone().and_then(parse_find_id);

        let (offers, total) = wallet
            .db
            .offers_page(OffersPageParams {
                kind: req.kind.map(|kind| match kind {
                    OfferKind::Normal => sage_database::OfferKind::Normal,
                    OfferKind::Partial => sage_database::OfferKind::Partial,
                }),
                status: req.status.map(decode_offer_status),
                find_text,
                find_id,
                side: match req.find_side.unwrap_or_default() {
                    OfferFindSide::Any => OfferSearchSide::Any,
                    OfferFindSide::Offered => OfferSearchSide::Offered,
                    OfferFindSide::Requested => OfferSearchSide::Requested,
                },
                sort: match req.sort_mode.unwrap_or_default() {
                    OfferSortMode::Created => OfferSortColumn::Created,
                    OfferSortMode::Expiration => OfferSortColumn::Expiration,
                },
                ascending: req.ascending,
                limit: req.limit,
                offset: req.offset.unwrap_or(0),
            })
            .await?;

        let mut records = Vec::new();

        for offer in offers {
            records.push(match offer {
                OfferListRow::Normal(offer) => self.offer_record(&wallet, offer).await?,
                OfferListRow::Partial(offer) => self.partial_offer_record(&wallet, *offer).await?,
            });
        }

        Ok(GetOffersResponse {
            offers: records,
            total,
        })
    }

    pub async fn get_offers_for_asset(
        &self,
        req: GetOffersForAsset,
    ) -> Result<GetOffersForAssetResponse> {
        let wallet = self.wallet()?;

        // Try to parse as different asset types based on prefix
        let asset_id = if req.asset_id.starts_with("nft") {
            parse_nft_id(req.asset_id)?
        } else if req.asset_id.starts_with("option") {
            parse_option_id(req.asset_id)?
        } else {
            parse_asset_id(req.asset_id)?
        };

        let offers = wallet
            .db
            .offers_for_asset(asset_id, Some(OfferStatus::Active))
            .await?;
        let mut records = Vec::new();

        for offer in offers {
            records.push(self.offer_record(&wallet, offer).await?);
        }

        for offer in wallet
            .db
            .partial_offers_for_asset(asset_id, Some(OfferStatus::Active))
            .await?
        {
            records.push(self.partial_offer_record(&wallet, offer).await?);
        }

        Ok(GetOffersForAssetResponse { offers: records })
    }

    pub async fn get_offer(&self, req: GetOffer) -> Result<GetOfferResponse> {
        let wallet = self.wallet()?;

        let offer_id = parse_offer_id(req.offer_id)?;

        let offer = if let Some(offer) = wallet.db.offer(offer_id).await? {
            self.offer_record(&wallet, offer).await?
        } else if let Some(offer) = wallet.db.partial_offer(offer_id).await? {
            self.partial_offer_record(&wallet, offer).await?
        } else {
            return Err(Error::MissingOffer(offer_id));
        };

        Ok(GetOfferResponse { offer })
    }

    pub async fn delete_offer(&self, req: DeleteOffer) -> Result<DeleteOfferResponse> {
        let wallet = self.wallet()?;
        let offer_id: Bytes32 = hex::decode(&req.offer_id)?.try_into()?;

        // A fork can restore funds between checking the status and deleting the terms.
        let mut tx = wallet.db.tx().await?;
        if let Some(row) = tx.partial_offer(offer_id).await? {
            // The funds of a partial offer are locked in its coin, and the offer is how the
            // wallet knows to claw them back, so it's kept for as long as it holds any. One
            // whose terms aren't known can't be clawed back anyway, and anyone can make the
            // wallet list those, so they can always be removed.
            if row.info.is_some()
                && !matches!(row.status, OfferStatus::Completed | OfferStatus::Cancelled)
            {
                return Err(Error::Wallet(WalletError::InvalidPartialOffer(
                    "the offer still holds funds, so it has to be cancelled first",
                )));
            }

            tx.delete_partial_offer(offer_id).await?;
            tx.commit().await?;

            return Ok(DeleteOfferResponse {});
        }

        tx.rollback().await?;
        wallet.db.delete_offer(offer_id).await?;

        Ok(DeleteOfferResponse {})
    }

    async fn offer_record(&self, wallet: &Wallet, offer: OfferRow) -> Result<OfferRecord> {
        let mut assets = wallet.db.offer_assets(offer.offer_id).await?;

        let mut maker = Vec::new();
        let mut taker = Vec::new();
        // A vault also needs the maker spends to identify reserved coins.
        let has_cats = assets
            .iter()
            .any(|row| row.asset.kind == AssetKind::Token && row.asset.hash != Bytes32::default());
        let bundle = if has_cats || wallet.kind.launcher_id().is_some() {
            decode_offer(&offer.encoded_offer)
                .inspect_err(|error| warn!(%error, "Cannot decode saved offer"))
                .ok()
        } else {
            None
        };
        let assets_info = if has_cats {
            bundle
                .as_ref()
                .and_then(|bundle| saved_offer_terms(bundle).ok())
                .unwrap_or_else(|| {
                    assets.clear();
                    AssetInfo::new()
                })
        } else {
            AssetInfo::new()
        };

        for OfferedAsset {
            mut asset,
            amount,
            royalty,
            is_requested,
            ..
        } in assets
        {
            if asset.kind == AssetKind::Token {
                asset.hidden_puzzle_hash = assets_info
                    .cat(asset.hash)
                    .and_then(|cat| cat.hidden_puzzle_hash);
            }
            let nft_info = if asset.kind == AssetKind::Nft {
                wallet.db.offer_nft_info(asset.hash).await?
            } else {
                None
            };

            let nft_royalty = nft_info
                .as_ref()
                .map(|info| {
                    Result::Ok(NftRoyalty {
                        royalty_address: Address::new(
                            info.royalty_puzzle_hash,
                            self.network().prefix(),
                        )
                        .encode()?,
                        royalty_basis_points: info.royalty_basis_points,
                    })
                })
                .transpose()?;

            // An NFT whose updater isn't known is never assumed to be append-only.
            let nft_metadata_updater_kind = (asset.kind == AssetKind::Nft).then(|| {
                encode_nft_updater_kind(
                    nft_info
                        .as_ref()
                        .map_or(NftUpdaterKind::Unknown, NftOfferInfo::metadata_updater_kind),
                )
            });

            // What an option holds isn't known if it couldn't be verified, but the offer still is.
            let option_assets = if asset.kind == AssetKind::Option {
                wallet
                    .db
                    .option_assets(asset.hash)
                    .await?
                    .map(|row| {
                        Result::Ok(OptionAssets {
                            underlying_asset: self.encode_asset(row.underlying_asset)?,
                            underlying_amount: Amount::u64(row.underlying_amount),
                            strike_asset: self.encode_asset(row.strike_asset)?,
                            strike_amount: Amount::u64(row.strike_amount),
                            expiration_seconds: row.expiration_seconds,
                        })
                    })
                    .transpose()?
            } else {
                None
            };

            let asset = OfferAsset {
                amount: Amount::u64(amount),
                royalty: Amount::u64(royalty),
                asset: self.encode_asset(asset)?,
                nft_royalty,
                option_assets,
                nft_metadata_updater_kind,
            };

            if is_requested {
                taker.push(asset);
            } else {
                maker.push(asset);
            }
        }

        // A damaged local copy cannot prove that a change of keys will
        // invalidate the offer. Another party may still have a usable copy.
        let reserved_coins = wallet.kind.launcher_id().is_some_and(|launcher_id| {
            bundle.as_ref().is_none_or(|bundle| {
                PendingVaultSpend::find(launcher_id, &bundle.coin_spends).is_none()
            })
        });

        Ok(OfferRecord {
            offer_id: hex::encode(offer.offer_id),
            offer: offer.encoded_offer,
            kind: OfferKind::Normal,
            status: encode_offer_status(offer.status),
            creation_timestamp: offer.inserted_timestamp,
            summary: OfferSummary {
                maker,
                taker,
                fee: Amount::u64(offer.fee),
                expiration_height: offer.expiration_height,
                expiration_timestamp: offer.expiration_timestamp,
                partial: None,
            },
            reserved_coins,
        })
    }

    pub async fn cancel_offer(&self, req: CancelOffer) -> Result<CancelOfferResponse> {
        let wallet = self.wallet()?;
        let spends = wallet.lock_spends().await;
        let offer_id = parse_offer_id(req.offer_id)?;
        let fee = parse_amount(req.fee)?;

        let (offers, partial_offer_coin_ids) =
            self.offers_to_cancel(&wallet, vec![offer_id]).await?;

        let fee_coin_ids = selectable_coin_ids(&wallet, req.coin_ids, None).await?;
        let coin_spends = build_with_fee!(self, fee, req.fee_per_cost, |fee| wallet
            .cancel_offers(
                offers.clone(),
                partial_offer_coin_ids.clone(),
                fee,
                fee_coin_ids.clone()
            )
            .await?);

        self.transact(coin_spends, req.auto_submit, &spends).await
    }

    pub async fn cancel_offers(&self, req: CancelOffers) -> Result<CancelOffersResponse> {
        let wallet = self.wallet()?;
        let spends = wallet.lock_spends().await;
        let fee = parse_amount(req.fee)?;

        let offer_ids = req
            .offer_ids
            .iter()
            .map(|offer_id| parse_offer_id(offer_id.clone()))
            .collect::<Result<Vec<_>>>()?;

        let offer_count = offer_ids.len();
        let (offers, partial_offer_coin_ids) = self.offers_to_cancel(&wallet, offer_ids).await?;

        // The fee is per offer (the UI labels it "Network Fee (per offer)"), but the batch is
        // one spend, so its fee coins are selected once and can never be picked twice.
        let total_fee = u64::try_from(offer_count)
            .ok()
            .and_then(|count| fee.checked_mul(count))
            .ok_or_else(|| Error::InvalidAmount("fee times offer count overflows".to_string()))?;

        let fee_coin_ids = selectable_coin_ids(&wallet, req.coin_ids, None).await?;
        let coin_spends = build_with_fee!(self, total_fee, req.fee_per_cost, |fee| wallet
            .cancel_offers(
                offers.clone(),
                partial_offer_coin_ids.clone(),
                fee,
                fee_coin_ids.clone()
            )
            .await?);

        self.transact(coin_spends, req.auto_submit, &spends).await
    }

    /// Looks up the offers to cancel: the spend bundles of the normal offers, and the coins to
    /// claw back for the partial offers.
    async fn offers_to_cancel(
        &self,
        wallet: &Wallet,
        offer_ids: Vec<Bytes32>,
    ) -> Result<(Vec<SpendBundle>, Vec<Bytes32>)> {
        let mut offers = Vec::new();
        let mut partial_offer_coin_ids = Vec::new();

        for offer_id in offer_ids {
            if let Some(row) = wallet.db.offer(offer_id).await? {
                if row.status == OfferStatus::Pending {
                    return Err(Error::OfferPending(offer_id));
                }

                offers.push(decode_offer(&row.encoded_offer)?);
            } else if let Some(row) = wallet.db.partial_offer(offer_id).await? {
                partial_offer_coin_ids.push(Self::partial_offer_cancel_coin(&row)?);
            } else {
                return Err(Error::MissingOffer(offer_id));
            }
        }

        Ok((offers, partial_offer_coin_ids))
    }
}

/// Interprets a search string as an exact id: 64-char hex (offer or asset id,
/// optional 0x prefix) or an nft / did:chia / option address.
fn parse_find_id(value: String) -> Option<Bytes32> {
    parse_hash(value.clone())
        .ok()
        .or_else(|| parse_nft_id(value.clone()).ok())
        .or_else(|| parse_did_id(value.clone()).ok())
        .or_else(|| parse_option_id(value).ok())
}

// Only for previously saved records. If a newer SDK no longer runs a
// maker's puzzle, the ordinary CAT transfer still keeps its revocation
// layer. A spend through the hidden puzzle can change it, so in that case
// only the actual child outputs can establish the terms.
fn saved_cat_terms(bundle: &SpendBundle) -> std::result::Result<AssetInfo, DriverError> {
    let mut ctx = SpendContext::new();
    let mut terms = AssetInfo::new();
    for spend in &bundle.coin_spends {
        let reveal = spend.puzzle_reveal.to_clvm(&mut ctx)?;
        let puzzle = Puzzle::parse(&ctx, reveal);
        if puzzle.curried_puzzle_hash() != spend.coin.puzzle_hash.into() {
            return Err(DriverError::WrongPuzzleHash);
        }
        let Some((info, _)) = CatInfo::parse(&ctx, puzzle)? else {
            continue;
        };
        if !sage_wallet::is_placeholder_spend(spend) {
            let solution = spend.solution.to_clvm(&mut ctx)?;
            match Cat::parse_children(&mut ctx, spend.coin, puzzle, solution) {
                Ok(Some(children)) => {
                    // A ring input that creates no children contributes no terms.
                    for child in children {
                        terms.insert_cat(
                            child.info.asset_id,
                            CatAssetInfo::new(child.info.hidden_puzzle_hash),
                        )?;
                    }
                    continue;
                }
                Err(error)
                    if Cat::parse(&ctx, spend.coin, puzzle, solution)?
                        .is_none_or(|cat| cat.revoked) =>
                {
                    return Err(error);
                }
                Err(_) => (),
                Ok(None) => return Err(DriverError::MissingAssetInfo),
            }
        }
        terms.insert_cat(info.asset_id, CatAssetInfo::new(info.hidden_puzzle_hash))?;
    }
    Ok(terms)
}

fn saved_offer_terms(bundle: &SpendBundle) -> std::result::Result<AssetInfo, DriverError> {
    match parse_offer(&mut SpendContext::new(), bundle) {
        Ok(offer) => Ok(offer.asset_info().clone()),
        Err(error) => {
            warn!(%error, "Cannot verify saved offer terms");
            saved_cat_terms(bundle)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{add_offer_amount, parse_find_id};
    use chia_wallet_sdk::prelude::*;

    #[test]
    fn saved_cat_terms_use_the_child_after_revocation() -> Result<(), DriverError> {
        use chia_wallet_sdk::puzzles::SETTLEMENT_PAYMENT_HASH;
        let mut ctx = SpendContext::new();
        let id = Bytes32::new([1; 32]);
        let hidden = ctx.delegated_spend(Conditions::new().create_coin(
            SETTLEMENT_PAYMENT_HASH.into(),
            30,
            Memos::None,
        ))?;
        let info = CatInfo::new(
            id,
            Some(ctx.tree_hash(hidden.puzzle).into()),
            Bytes32::new([2; 32]),
        );
        let coin = Coin::new(id, info.puzzle_hash().into(), 30);
        let cat = Cat::new(coin, None, info);
        Cat::spend_all(&mut ctx, &[CatSpend::revoke(cat, hidden)])?;
        let bundle = SpendBundle::new(ctx.take(), Signature::default());
        let terms = super::saved_cat_terms(&bundle)?;
        assert_eq!(
            terms.cat(id).expect("settlement child").hidden_puzzle_hash,
            None
        );
        Ok(())
    }

    #[test]
    fn offer_totals_refuse_to_wrap() {
        let mut total = 0;
        add_offer_amount(&mut total, u64::MAX - 1).expect("fits");
        add_offer_amount(&mut total, 1).expect("fits");
        assert_eq!(total, u64::MAX);

        // Unchecked, u64::MAX + 2 wraps to 1 mojo.
        let mut total = u64::MAX;
        assert!(add_offer_amount(&mut total, 2).is_err());
        assert_eq!(total, u64::MAX);
    }

    #[test]
    fn parses_hex_ids_with_or_without_prefix() {
        let id = Bytes32::new([7; 32]);
        assert_eq!(parse_find_id(hex::encode(id)), Some(id));
        assert_eq!(parse_find_id(format!("0x{}", hex::encode(id))), Some(id));
    }

    #[test]
    fn parses_nft_addresses() {
        let id = Bytes32::new([9; 32]);
        let nft = Address::new(id, "nft".to_string()).encode().unwrap();
        assert_eq!(parse_find_id(nft), Some(id));
    }

    #[test]
    fn ignores_plain_text() {
        assert_eq!(parse_find_id("spacebucks".to_string()), None);
        assert_eq!(parse_find_id("abcd".to_string()), None);
    }
}
