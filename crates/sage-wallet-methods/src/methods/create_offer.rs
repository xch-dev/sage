use std::{
    collections::HashSet,
    time::{SystemTime, UNIX_EPOCH},
};

use async_trait::async_trait;
use chia_wallet_sdk::utils::Address;
use sage::{Error as SageError, MakeOfferRoyalties};
use sage_api::{
    Amount, ErrorKind, GetNetwork, GetNft, GetOption, GetToken, MakeOffer, MakeOfferResponse,
    OfferAmount,
};
use serde::{Deserialize, Serialize};
use specta::Type;
use unicode_normalization::UnicodeNormalization;
use utoipa::ToSchema;

use crate::{
    CallError, MethodError, MethodParams, WalletApprovalBody, WalletCall, WalletCallMethod,
    WalletMethod, network::xch_ticker,
};
use sage_auth::Gate;

#[derive(Debug, Clone, Copy)]
pub struct WalletCreateOffer;

#[derive(Debug, Clone, Deserialize, Serialize, Type, ToSchema)]
#[serde(untagged)]
pub enum WalletCreateOfferAmount {
    String(String),
    Number(u64),
}

impl WalletCreateOfferAmount {
    /// The amount as an integer number of mojos, so the approval shows exactly
    /// what the wallet will be asked to offer or request.
    pub(super) fn mojos(&self) -> Result<u64, MethodError> {
        match self {
            Self::Number(value) => Ok(*value),
            Self::String(value) => {
                if value.is_empty() || !value.bytes().all(|byte| byte.is_ascii_digit()) {
                    return Err(MethodError::invalid_request(format!(
                        "amount must be an integer number of mojos: {value:?}"
                    )));
                }

                value.parse::<u64>().map_err(|_| {
                    MethodError::invalid_request(format!("amount is out of range: {value}"))
                })
            }
        }
    }
}

/// One asset leg of an offer. An empty or missing `assetId` is XCH; otherwise it
/// is a CAT asset id, an NFT id or an option id, as `chia_createOffer` accepts.
#[derive(Debug, Clone, Deserialize, Serialize, Type, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WalletCreateOfferAsset {
    #[serde(default)]
    pub asset_id: Option<String>,
    /// Accepted only so it can be refused with a clear error: Sage looks up a
    /// requested CAT's hidden puzzle hash itself, and an app must not be able to
    /// swap in a revocable variant of the CAT the user thinks they are receiving.
    #[serde(default, skip_serializing)]
    #[specta(skip)]
    #[schema(ignore)]
    pub hidden_puzzle_hash: Option<String>,
    pub amount: WalletCreateOfferAmount,
}

impl WalletCreateOfferAsset {
    fn asset_id(&self) -> Option<String> {
        self.asset_id
            .as_deref()
            .map(str::trim)
            .filter(|id| !id.is_empty())
            .map(ToString::to_string)
    }
}

/// Mirrors the `WalletConnect` command `chia_createOffer`, plus an optional expiration.
#[derive(Debug, Clone, Deserialize, Serialize, Type, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WalletCreateOfferParams {
    pub offer_assets: Vec<WalletCreateOfferAsset>,
    pub request_assets: Vec<WalletCreateOfferAsset>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fee: Option<WalletCreateOfferAmount>,
    /// The fee, in mojos, for first splitting the XCH and CAT coins the offer spends into coins of
    /// the exact amounts it spends, so the offer doesn't lock up the rest of the balance. Omit it
    /// to offer the coins as they are. The split is only made, and its fee only paid, if the
    /// coins don't already match. It needs an offered XCH or CAT, or a `fee`, since otherwise the
    /// offer spends no coins to split. A split offer can't be taken until the split is
    /// confirmed: see `splitTransactionId` in the result.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pre_split_fee: Option<WalletCreateOfferAmount>,
    /// Unix time in seconds. It must be in the future; omit it for an offer that
    /// never expires for a regular wallet. Vault offers expire after seven days by default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at_second: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct WalletCreateOfferResult {
    pub offer: String,
    pub id: String,
    /// The transaction that splits the offered coins, if one was made. The offer can't be taken
    /// until it's confirmed. It leaves `wallet.getPendingTransactions` when it's confirmed, but
    /// also if it fails or expires. To tell which, look up a coin from its `created` list there
    /// with `wallet.getCoinsByIds` once it has left: a confirmed split's coin is returned with a
    /// `createdHeight`, and a failed split's coin isn't returned at all, in which case the offer
    /// can never be taken.
    pub split_transaction_id: Option<String>,
}

impl From<MakeOfferResponse> for WalletCreateOfferResult {
    fn from(response: MakeOfferResponse) -> Self {
        Self {
            offer: response.offer,
            id: response.offer_id,
            split_transaction_id: response.pre_split_transaction_id,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum WalletCreateOfferApprovalAssetKind {
    Xch,
    Cat,
    Nft,
    Option,
}

/// The CAT standard, used to show a CAT amount when the wallet has no record of
/// the CAT and so does not know its precision.
const DEFAULT_CAT_PRECISION: u8 = 3;
const XCH_PRECISION: u8 = 12;

/// 9999-12-31T23:59:59Z. A later expiry can't be shown as a date on the approval.
pub(crate) const MAX_EXPIRES_AT_SECOND: u64 = 253_402_300_799;

#[derive(Debug, Clone, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct WalletCreateOfferApprovalAsset {
    pub kind: WalletCreateOfferApprovalAssetKind,
    pub asset_id: Option<String>,
    pub name: Option<String>,
    pub ticker: Option<String>,
    /// Decimal places used to show `amount`.
    pub precision: u8,
    /// False when the wallet has no record of the CAT and `precision` is the
    /// 3-decimal CAT default.
    pub precision_known: bool,
    /// A non-XCH asset whose name or ticker is "XCH", which the approval must not
    /// let pass for real XCH.
    pub impersonates_xch: bool,
    /// The amount in mojos.
    pub amount: String,
    /// NFT royalties paid on top of an offered XCH or CAT amount, in mojos, for the royalty NFTs
    /// the offer requests. Zero for requested assets.
    pub royalty: String,
    /// `amount` plus `royalty`: what the offer spends of this asset, in mojos.
    pub total: String,
    /// Who can take a requested CAT back at any time, if it's revocable. This comes from the
    /// wallet, since apps can't choose it.
    pub revocation_address: Option<String>,
}

#[derive(Debug, Clone, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct WalletCreateOfferApprovalSummary {
    pub offered: Vec<WalletCreateOfferApprovalAsset>,
    pub requested: Vec<WalletCreateOfferApprovalAsset>,
    pub fee: String,
    /// What the fees are paid in: XCH, or its name on a testnet.
    pub fee_ticker: String,
    /// The fee for splitting the offered coins first, in mojos, if the offer splits them.
    pub pre_split_fee: Option<String>,
    /// Whether the vault sets coins aside for this offer.
    pub reserves_coins: bool,
    pub expires_at_second: Option<u64>,
}

#[derive(Debug, Clone)]
pub(super) struct ValidatedLeg {
    pub(super) kind: WalletCreateOfferApprovalAssetKind,
    pub(super) asset_id: Option<String>,
    pub(super) amount: u64,
}

#[derive(Debug, Clone)]
struct ValidatedOffer {
    offered: Vec<ValidatedLeg>,
    requested: Vec<ValidatedLeg>,
    fee: u64,
    pre_split_fee: Option<u64>,
    expires_at_second: Option<u64>,
}

/// Classifies an asset id by its form. `make_offer` does the full parsing; this
/// only decides how the approval labels and looks up the asset, and refuses ids
/// that `make_offer` could not accept or that would read as XCH.
fn asset_kind(
    asset_id: Option<&str>,
    field: &str,
) -> Result<WalletCreateOfferApprovalAssetKind, MethodError> {
    let Some(asset_id) = asset_id else {
        return Ok(WalletCreateOfferApprovalAssetKind::Xch);
    };

    if asset_id.len() == 64 && asset_id.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        // The all-zero asset id is how the wallet stores XCH itself, so the
        // approval would label it as XCH while the offer treats it as a CAT.
        if asset_id.bytes().all(|byte| byte == b'0') {
            return Err(MethodError::invalid_request(format!(
                "{field} assetId must not be the zero asset id; omit assetId for XCH"
            )));
        }
        return Ok(WalletCreateOfferApprovalAssetKind::Cat);
    }

    if asset_id.starts_with("nft1") {
        return Ok(WalletCreateOfferApprovalAssetKind::Nft);
    }

    if asset_id.starts_with("option1") {
        return Ok(WalletCreateOfferApprovalAssetKind::Option);
    }

    Err(MethodError::invalid_request(format!(
        "{field} assetId must be empty for XCH, a CAT asset id, an NFT id or an option id: {asset_id:?}"
    )))
}

pub(super) fn validate_legs(
    legs: &[WalletCreateOfferAsset],
    field: &str,
) -> Result<Vec<ValidatedLeg>, MethodError> {
    // make_offer adds up repeated XCH and CAT entries and keeps one of each repeated NFT or
    // option, so a list with repeats would sign something other than the approval shows.
    let mut seen = HashSet::new();

    legs.iter()
        .map(|leg| {
            if leg.hidden_puzzle_hash.is_some() {
                return Err(MethodError::invalid_request(format!(
                    "{field} hiddenPuzzleHash is not supported: Sage uses the hidden puzzle \
                     hash it already knows for a CAT, so remove hiddenPuzzleHash"
                )));
            }

            // Asset ids are case-insensitive, so they're compared and passed on in lowercase.
            let asset_id = leg.asset_id().map(|id| id.to_ascii_lowercase());
            let kind = asset_kind(asset_id.as_deref(), field)?;
            let amount = leg.amount.mojos()?;

            if !seen.insert(asset_id.clone()) {
                return Err(MethodError::invalid_request(format!(
                    "{field} lists {} more than once; give each asset one entry",
                    asset_id.as_deref().unwrap_or("XCH")
                )));
            }

            if amount == 0 {
                return Err(MethodError::invalid_request(format!(
                    "{field} amounts must be greater than zero"
                )));
            }

            if matches!(
                kind,
                WalletCreateOfferApprovalAssetKind::Nft
                    | WalletCreateOfferApprovalAssetKind::Option
            ) && amount != 1
            {
                return Err(MethodError::invalid_request(format!(
                    "{field} amounts for NFTs and options must be 1"
                )));
            }

            Ok(ValidatedLeg {
                kind,
                asset_id,
                amount,
            })
        })
        .collect()
}

pub(super) fn validate_expiry(expiry: Option<u64>, now_seconds: u64) -> Result<(), MethodError> {
    if let Some(expires_at_second) = expiry
        && expires_at_second <= now_seconds
    {
        return Err(MethodError::invalid_request(format!(
            "expiresAtSecond is in the past: {expires_at_second}"
        )));
    }

    Ok(())
}

fn validate_params(params: &WalletCreateOfferParams) -> Result<ValidatedOffer, MethodError> {
    if params.offer_assets.is_empty() && params.request_assets.is_empty() {
        return Err(MethodError::invalid_request(
            "an offer must offer or request at least one asset",
        ));
    }

    if let Some(expires_at_second) = params.expires_at_second
        && expires_at_second > MAX_EXPIRES_AT_SECOND
    {
        return Err(MethodError::invalid_request(format!(
            "expiresAtSecond is after the year 9999: {expires_at_second}; omit it for an offer \
             that never expires"
        )));
    }

    let offer = ValidatedOffer {
        offered: validate_legs(&params.offer_assets, "offerAssets")?,
        requested: validate_legs(&params.request_assets, "requestAssets")?,
        fee: params
            .fee
            .as_ref()
            .map(WalletCreateOfferAmount::mojos)
            .transpose()?
            .unwrap_or(0),
        pre_split_fee: params
            .pre_split_fee
            .as_ref()
            .map(WalletCreateOfferAmount::mojos)
            .transpose()?,
        expires_at_second: params.expires_at_second,
    };

    // As make_offer requires, so the app hears about it before the user is asked to approve.
    if offer.offered.is_empty() && offer.fee == 0 {
        return Err(MethodError::invalid_request(
            "an offer that only requests assets needs a fee",
        ));
    }

    // Only XCH and CAT coins are split, so an offer which spends none has nothing to split, and
    // the approval shouldn't show a split fee for it.
    let spends_fungible_coins = offer.fee > 0
        || offer.offered.iter().any(|leg| {
            matches!(
                leg.kind,
                WalletCreateOfferApprovalAssetKind::Xch | WalletCreateOfferApprovalAssetKind::Cat
            )
        });

    if offer.pre_split_fee.is_some() && !spends_fungible_coins {
        return Err(MethodError::invalid_request(
            "preSplitFee needs an offered XCH or CAT, or a fee, since there are no coins to split",
        ));
    }

    Ok(offer)
}

pub(crate) fn now_seconds() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs())
}

fn offer_amounts(legs: &[ValidatedLeg]) -> Vec<OfferAmount> {
    legs.iter()
        .map(|leg| OfferAmount {
            asset_id: leg.asset_id.clone(),
            // Only the wallet can supply this, when completing the call.
            hidden_puzzle_hash: None,
            amount: Amount::Number(leg.amount),
        })
        .collect()
}

impl ValidatedOffer {
    fn to_request(&self) -> MakeOffer {
        MakeOffer {
            require_explicit_terms: true,
            requested_assets: offer_amounts(&self.requested),
            offered_assets: offer_amounts(&self.offered),
            fee: Amount::Number(self.fee),
            receive_address: None,
            expires_at_second: self.expires_at_second,
            never_expires: None,
            reserve_coins: None,
            // Import it, so the offer is listed on the Offers page, can be cancelled
            // there, and its coins are reserved like any offer made in Sage.
            auto_import: true,
            coin_ids: None,
            confirmed_handles: Vec::new(),
            // A fixed fee, so the approval shows exactly what the split may cost.
            pre_split_fee: self.pre_split_fee.map(Amount::Number),
            pre_split_fee_per_cost: None,
        }
    }
}

/// The royalty `make_offer` pays on top of an offered leg. Royalties are paid in the offered XCH
/// and CATs, so a requested leg, an NFT or an option pays none.
fn leg_royalty(leg: &ValidatedLeg, royalties: &MakeOfferRoyalties) -> u64 {
    match leg.kind {
        WalletCreateOfferApprovalAssetKind::Xch => royalties.xch,
        WalletCreateOfferApprovalAssetKind::Cat => leg
            .asset_id
            .as_ref()
            .and_then(|asset_id| royalties.cats.get(asset_id).copied())
            .unwrap_or(0),
        WalletCreateOfferApprovalAssetKind::Nft | WalletCreateOfferApprovalAssetKind::Option => 0,
    }
}

/// Reports a failure to make or price the offer. Errors caused by the request itself, such as an
/// NFT id that can't be found, are the app's to fix and are reported as invalid requests.
pub(super) fn make_offer_error(method: &str, err: SageError) -> MethodError {
    match err {
        SageError::OfferRoyaltiesChanged => MethodError::invalid_request(
            "the offer's royalties changed after it was approved; request it again",
        ),
        err if matches!(err.kind(), ErrorKind::Api | ErrorKind::NotFound) => {
            MethodError::invalid_request(format!("{method}: {err}"))
        }
        err => MethodError::from_wallet(method, &err),
    }
}

/// Folds the Cyrillic, Greek and small capital lookalikes of the letters in "TXCH" to them.
/// Fullwidth, mathematical and Roman numeral forms are folded by NFKC first.
fn fold_xch_lookalike(c: char) -> char {
    match c {
        'Т' | 'т' | 'Τ' | 'τ' | 'ᴛ' => 't',
        'Х' | 'х' | 'Χ' | 'χ' => 'x',
        'С' | 'с' | 'Ϲ' | 'ϲ' | 'ᴄ' => 'c',
        'Н' | 'н' | 'Η' | 'һ' | 'ʜ' => 'h',
        c => c,
    }
}

/// Shows the offer that will be made, with the royalties it pays on top of the offered XCH and CATs.
pub(crate) async fn create_offer_approval(
    gate: &Gate,
    offer: &MakeOffer,
    royalties: &MakeOfferRoyalties,
) -> Result<WalletApprovalBody, MethodError> {
    let mut offered = Vec::with_capacity(offer.offered_assets.len());
    for leg in approval_legs(&offer.offered_assets, "offerAssets")? {
        let royalty = leg_royalty(&leg, royalties);
        offered.push(approval_asset(gate, leg, royalty).await?);
    }

    let mut requested = Vec::with_capacity(offer.requested_assets.len());
    for (leg, amount) in approval_legs(&offer.requested_assets, "requestAssets")?
        .into_iter()
        .zip(&offer.requested_assets)
    {
        let mut asset = approval_asset(gate, leg, 0).await?;
        if let Some(hash) = &amount.hidden_puzzle_hash {
            let mut bytes = [0; 32];
            hex::decode_to_slice(hash, &mut bytes)
                .map_err(|err| MethodError::internal_error(err.to_string()))?;
            let network = gate
                .lookups()
                .get_network(GetNetwork {})
                .await
                .map_err(|err| MethodError::internal_error(err.to_string()))?;
            asset.revocation_address = Some(
                Address::new(bytes.into(), network.network.prefix())
                    .encode()
                    .map_err(|err| MethodError::internal_error(err.to_string()))?,
            );
        }
        requested.push(asset);
    }

    Ok(WalletApprovalBody::CreateOffer {
        summary: approval_summary(offer, offered, requested, xch_ticker(gate).await)?,
    })
}

fn approval_legs(amounts: &[OfferAmount], field: &str) -> Result<Vec<ValidatedLeg>, MethodError> {
    amounts
        .iter()
        .map(|leg| {
            Ok(ValidatedLeg {
                kind: asset_kind(leg.asset_id.as_deref(), field)?,
                asset_id: leg.asset_id.clone(),
                amount: offer_mojos(&leg.amount)?,
            })
        })
        .collect()
}

/// An amount in an offer made by [`ValidatedOffer::to_request`], where they're all whole mojos.
fn offer_mojos(amount: &Amount) -> Result<u64, MethodError> {
    amount
        .to_u64()
        .ok_or_else(|| MethodError::internal_error("the offer has an invalid amount"))
}

/// The approval for an offer, with its offered and requested assets already labelled. Every
/// fee the offer may pay is part of it.
fn approval_summary(
    offer: &MakeOffer,
    offered: Vec<WalletCreateOfferApprovalAsset>,
    requested: Vec<WalletCreateOfferApprovalAsset>,
    fee_ticker: String,
) -> Result<WalletCreateOfferApprovalSummary, MethodError> {
    let pre_split_fee = offer.pre_split_fee.as_ref().map(offer_mojos).transpose()?;

    Ok(WalletCreateOfferApprovalSummary {
        offered,
        requested,
        fee: offer_mojos(&offer.fee)?.to_string(),
        fee_ticker,
        pre_split_fee: pre_split_fee.map(|fee| fee.to_string()),
        expires_at_second: offer.expires_at_second,
        reserves_coins: offer.reserve_coins.unwrap_or(false),
    })
}

/// Whether a label reads as "XCH", or "TXCH" as on testnets, ignoring case, spaces, punctuation and invisible characters
/// such as zero-width spaces, and with lookalike letters folded.
pub(crate) fn is_xch_label(label: Option<&str>) -> bool {
    label.is_some_and(|label| {
        let label = label
            .nfkc()
            .filter(|c| c.is_alphanumeric())
            .map(fold_xch_lookalike)
            .collect::<String>()
            .to_ascii_lowercase();
        matches!(label.as_str(), "xch" | "txch")
    })
}

pub(super) fn approval_asset_from_labels(
    leg: ValidatedLeg,
    royalty: u64,
    name: Option<String>,
    ticker: Option<String>,
    precision: Option<u8>,
) -> Result<WalletCreateOfferApprovalAsset, MethodError> {
    let (precision, precision_known) = match (leg.kind, precision) {
        (_, Some(precision)) => (precision, true),
        (WalletCreateOfferApprovalAssetKind::Xch, None) => (XCH_PRECISION, true),
        (WalletCreateOfferApprovalAssetKind::Cat, None) => (DEFAULT_CAT_PRECISION, false),
        // NFTs and options are single, indivisible coins.
        (
            WalletCreateOfferApprovalAssetKind::Nft | WalletCreateOfferApprovalAssetKind::Option,
            None,
        ) => (0, true),
    };

    let impersonates_xch = leg.kind != WalletCreateOfferApprovalAssetKind::Xch
        && (is_xch_label(name.as_deref()) || is_xch_label(ticker.as_deref()));

    let total = leg.amount.checked_add(royalty).ok_or_else(|| {
        MethodError::invalid_request(format!(
            "the amount plus royalties for {} is more than a u64",
            leg.asset_id.as_deref().unwrap_or("XCH")
        ))
    })?;

    Ok(WalletCreateOfferApprovalAsset {
        kind: leg.kind,
        asset_id: leg.asset_id,
        name,
        ticker,
        precision,
        precision_known,
        impersonates_xch,
        amount: leg.amount.to_string(),
        royalty: royalty.to_string(),
        total: total.to_string(),
        revocation_address: None,
    })
}

async fn approval_asset(
    gate: &Gate,
    leg: ValidatedLeg,
    royalty: u64,
) -> Result<WalletCreateOfferApprovalAsset, MethodError> {
    // Labels are best effort: a CAT, NFT or option the wallet has never seen has
    // no record, and the approval then shows its kind and id.
    let (name, ticker, precision) = match leg.kind {
        WalletCreateOfferApprovalAssetKind::Xch | WalletCreateOfferApprovalAssetKind::Cat => {
            let token = gate
                .lookups()
                .get_token(GetToken {
                    asset_id: leg.asset_id.clone(),
                })
                .await
                .ok()
                .and_then(|response| response.token);

            match token {
                Some(token) => (token.name, token.ticker, Some(token.precision)),
                None => (None, None, None),
            }
        }
        WalletCreateOfferApprovalAssetKind::Nft => {
            let name = match leg.asset_id.clone() {
                Some(nft_id) => gate
                    .lookups()
                    .get_nft(GetNft { nft_id })
                    .await
                    .ok()
                    .and_then(|response| response.nft)
                    .and_then(|nft| nft.name),
                None => None,
            };
            (name, None, None)
        }
        WalletCreateOfferApprovalAssetKind::Option => {
            let name = match leg.asset_id.clone() {
                Some(option_id) => gate
                    .lookups()
                    .get_option(GetOption { option_id })
                    .await
                    .ok()
                    .and_then(|response| response.option)
                    .and_then(|option| option.name),
                None => None,
            };
            (name, None, None)
        }
    };

    approval_asset_from_labels(leg, royalty, name, ticker, precision)
}

#[async_trait]
impl WalletMethod for WalletCreateOffer {
    fn name(&self) -> &'static str {
        "wallet.createOffer"
    }

    // Its own capability, so an app that only makes offers isn't granted signing
    // of arbitrary coin spends. Every offer still needs per-request approval.
    fn operation(&self) -> &'static str {
        "make_offer_with_royalties"
    }

    fn call_method(&self) -> Option<&dyn WalletCallMethod> {
        Some(self)
    }
}

#[async_trait]
impl WalletCallMethod for WalletCreateOffer {
    async fn call(&self, _gate: &Gate, params: MethodParams<'_>) -> Result<WalletCall, CallError> {
        let params: WalletCreateOfferParams = params.required(self.name())?;
        let offer = validate_params(&params)?.to_request();
        let royalties = MakeOfferRoyalties::default();
        Ok(WalletCall::CreateOffer { offer, royalties })
    }

    /// Prices the royalties. Requesting a royalty NFT makes the offer pay its royalty, so the user
    /// has to see and approve them.
    async fn complete(&self, gate: &Gate, call: WalletCall) -> Result<WalletCall, CallError> {
        let WalletCall::CreateOffer { mut offer, .. } = call else {
            return Ok(call);
        };
        validate_expiry(offer.expires_at_second, now_seconds())?;
        let (expires, reserve) = gate
            .lookups()
            .offer_defaults(offer.expires_at_second)
            .await
            .map_err(|err| {
                CallError::from_gate(self.name(), err, false, |err| self.wallet_error(err))
            })?;
        offer.expires_at_second = expires;
        offer.reserve_coins = Some(reserve);
        // The gate binds approval to this exact offer, including an explicit absence of
        // revocation terms. Don't let the spend pick up a revoker learned while waiting.
        for leg in &mut offer.requested_assets {
            if asset_kind(leg.asset_id.as_deref(), "requestAssets")?
                != WalletCreateOfferApprovalAssetKind::Cat
            {
                continue;
            }
            let token = gate
                .lookups()
                .get_token(GetToken {
                    asset_id: leg.asset_id.clone(),
                })
                .await
                .map_err(|err| MethodError::internal_error(err.to_string()))?
                .token;
            leg.hidden_puzzle_hash = token
                .and_then(|token| token.revocation_address)
                .map(|address| {
                    Address::decode(&address).map(|address| hex::encode(address.puzzle_hash))
                })
                .transpose()
                .map_err(|err| MethodError::internal_error(err.to_string()))?;
        }
        let royalties = gate
            .lookups()
            .make_offer_royalties(offer.clone())
            .await
            .map_err(|err| {
                CallError::from_gate(self.name(), err, false, |err| self.wallet_error(err))
            })?;

        Ok(WalletCall::CreateOffer { offer, royalties })
    }

    fn wallet_error(&self, error: SageError) -> MethodError {
        make_offer_error(self.name(), error)
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    const NOW: u64 = 1_800_000_000;
    const CAT_ID: &str = "a628c1c2c6fcb74d53746157e438e108eab5c0bb3e5c80ff9b1910b3e4832913";

    fn params(value: serde_json::Value) -> WalletCreateOfferParams {
        serde_json::from_value(value).expect("params should decode")
    }

    fn validate(value: serde_json::Value) -> Result<ValidatedOffer, MethodError> {
        let offer = validate_params(&params(value))?;
        validate_expiry(offer.expires_at_second, NOW)?;
        Ok(offer)
    }

    fn error_message(result: Result<ValidatedOffer, MethodError>) -> String {
        match result {
            Ok(_) => panic!("params should be rejected"),
            Err(error) => format!("{error:?}"),
        }
    }

    fn leg(kind: WalletCreateOfferApprovalAssetKind, asset_id: Option<&str>) -> ValidatedLeg {
        ValidatedLeg {
            kind,
            asset_id: asset_id.map(ToString::to_string),
            amount: 1000,
        }
    }

    #[test]
    fn approval_shows_the_completed_offers_vault_settings() {
        let mut offer = validate(json!({
            "offerAssets": [{ "amount": 1000 }],
            "requestAssets": [{ "assetId": CAT_ID, "amount": 250 }]
        }))
        .expect("valid params")
        .to_request();
        offer.expires_at_second = Some(NOW + 100);
        offer.reserve_coins = Some(true);
        let summary = approval_summary(&offer, vec![], vec![], "TXCH".to_string()).unwrap();
        assert_eq!(summary.expires_at_second, offer.expires_at_second);
        assert!(summary.reserves_coins);
    }

    #[test]
    fn create_offer_maps_to_an_imported_make_offer() {
        let request = validate(json!({
            "offerAssets": [{ "assetId": "", "amount": 1000 }],
            "requestAssets": [{ "assetId": CAT_ID, "amount": "250" }],
            "fee": "5",
            "expiresAtSecond": 1_900_000_000
        }))
        .expect("valid params")
        .to_request();

        assert!(request.auto_import);
        assert!(request.coin_ids.is_none());
        assert!(request.receive_address.is_none());
        assert_eq!(request.expires_at_second, Some(1_900_000_000));
        assert!(matches!(request.fee, Amount::Number(5)));

        assert_eq!(request.offered_assets.len(), 1);
        assert_eq!(request.offered_assets[0].asset_id, None);
        assert!(matches!(
            request.offered_assets[0].amount,
            Amount::Number(1000)
        ));

        assert_eq!(request.requested_assets.len(), 1);
        assert_eq!(
            request.requested_assets[0].asset_id.as_deref(),
            Some(CAT_ID)
        );
        assert_eq!(request.requested_assets[0].hidden_puzzle_hash, None);
        assert!(matches!(
            request.requested_assets[0].amount,
            Amount::Number(250)
        ));
    }

    #[test]
    fn pre_split_fee_is_a_fixed_fee() {
        let request = validate(json!({
            "offerAssets": [{ "amount": 1000 }],
            "requestAssets": [],
            "preSplitFee": "25"
        }))
        .expect("valid params")
        .to_request();
        assert!(matches!(request.pre_split_fee, Some(Amount::Number(25))));
        assert!(request.pre_split_fee_per_cost.is_none());

        // A free split is allowed, as in Sage's own offer page.
        let request = validate(json!({
            "offerAssets": [{ "amount": 1000 }],
            "requestAssets": [],
            "preSplitFee": 0
        }))
        .expect("valid params")
        .to_request();
        assert!(matches!(request.pre_split_fee, Some(Amount::Number(0))));

        let request = validate(json!({
            "offerAssets": [{ "amount": 1000 }],
            "requestAssets": []
        }))
        .expect("valid params")
        .to_request();
        assert!(request.pre_split_fee.is_none());
        assert!(request.pre_split_fee_per_cost.is_none());

        for fee in [
            json!("1.5"),
            json!("-1"),
            json!(""),
            json!("18446744073709551616"),
        ] {
            let result = validate(json!({
                "offerAssets": [{ "amount": 1000 }],
                "requestAssets": [],
                "preSplitFee": fee
            }));
            assert!(result.is_err(), "pre-split fee {fee} should be rejected");
        }
    }

    #[test]
    fn approval_shows_the_pre_split_fee() {
        let summary = |params: serde_json::Value| {
            approval_summary(
                &validate(params).expect("valid params").to_request(),
                Vec::new(),
                Vec::new(),
                "TXCH".to_string(),
            )
            .expect("the amounts are valid")
        };

        let split = summary(json!({
            "offerAssets": [{ "amount": 1000 }],
            "requestAssets": [],
            "fee": 5,
            "preSplitFee": "25"
        }));
        assert_eq!(split.fee, "5");
        assert_eq!(split.pre_split_fee.as_deref(), Some("25"));

        let unsplit = summary(json!({
            "offerAssets": [{ "amount": 1000 }],
            "requestAssets": []
        }));
        assert_eq!(unsplit.pre_split_fee, None);
    }

    #[test]
    fn pre_split_fee_needs_coins_to_split() {
        for params in [
            // Only an NFT or option is offered, with no fee.
            json!({
                "offerAssets": [{ "assetId": NFT_ID, "amount": 1 }],
                "requestAssets": [{ "amount": 1000 }],
                "preSplitFee": 25
            }),
            json!({
                "offerAssets": [{ "assetId": OPTION_ID, "amount": 1 }],
                "requestAssets": [{ "amount": 1000 }],
                "preSplitFee": 0
            }),
        ] {
            let message = error_message(validate(params));
            assert!(message.contains("no coins to split"), "{message}");
        }

        // A fee, or an offered XCH or CAT, is paid with coins that can be split.
        for params in [
            json!({
                "offerAssets": [{ "assetId": NFT_ID, "amount": 1 }],
                "requestAssets": [{ "amount": 1000 }],
                "fee": 1,
                "preSplitFee": 25
            }),
            json!({
                "offerAssets": [],
                "requestAssets": [{ "amount": 1000 }],
                "fee": 1,
                "preSplitFee": 25
            }),
            json!({
                "offerAssets": [{ "assetId": CAT_ID, "amount": 1 }],
                "requestAssets": [],
                "preSplitFee": 25
            }),
        ] {
            validate(params).expect("there are coins to split");
        }
    }

    #[test]
    fn result_carries_the_split_transaction() {
        let response = |pre_split_transaction_id: Option<&str>| MakeOfferResponse {
            reserved_coins: false,
            offer: "offer1".to_string(),
            offer_id: "id".to_string(),
            pre_split_transaction_id: pre_split_transaction_id.map(ToString::to_string),
        };

        let result = WalletCreateOfferResult::from(response(Some("split")));
        assert_eq!(result.split_transaction_id.as_deref(), Some("split"));

        let result = WalletCreateOfferResult::from(response(None));
        assert_eq!(result.split_transaction_id, None);

        let json = serde_json::to_value(WalletCreateOfferResult::from(response(Some("split"))))
            .expect("serializes");
        assert_eq!(json["splitTransactionId"], "split");
    }

    #[test]
    fn missing_fee_is_zero() {
        let offer = validate(json!({
            "offerAssets": [{ "amount": 1 }],
            "requestAssets": []
        }))
        .expect("valid params");

        assert_eq!(offer.fee, 0);
        assert_eq!(offer.offered[0].asset_id, None);
    }

    #[test]
    fn invalid_amounts_are_rejected() {
        for amount in [
            json!(0),
            json!("0"),
            json!(""),
            json!("-1"),
            json!("1.5"),
            json!("1e3"),
            json!(" 1"),
            json!("18446744073709551616"),
        ] {
            let result = validate(json!({
                "offerAssets": [{ "assetId": "", "amount": amount }],
                "requestAssets": []
            }));

            assert!(result.is_err(), "amount {amount} should be rejected");
        }
    }

    #[test]
    fn invalid_fee_is_rejected() {
        let result = validate(json!({
            "offerAssets": [{ "amount": 1 }],
            "requestAssets": [],
            "fee": "1.5"
        }));

        assert!(result.is_err());
    }

    #[test]
    fn request_only_offer_needs_a_fee() {
        for fee in [json!(null), json!(0), json!("0")] {
            let message = error_message(validate(json!({
                "offerAssets": [],
                "requestAssets": [{ "amount": 1 }],
                "fee": fee
            })));
            assert!(message.contains("needs a fee"), "{message}");
        }

        validate(json!({
            "offerAssets": [],
            "requestAssets": [{ "amount": 1 }],
            "fee": 1
        }))
        .expect("a request-only offer with a fee is valid");
    }

    #[test]
    fn empty_offer_is_rejected() {
        let result = validate(json!({
            "offerAssets": [],
            "requestAssets": []
        }));

        assert!(result.is_err());
    }

    #[test]
    fn unknown_fields_are_rejected() {
        let error = serde_json::from_value::<WalletCreateOfferParams>(json!({
            "offerAssets": [],
            "requestAssets": [],
            "coinIds": ["coin-id"]
        }))
        .expect_err("unknown top-level fields must be rejected");
        assert!(error.to_string().contains("unknown field"));

        let error = serde_json::from_value::<WalletCreateOfferParams>(json!({
            "offerAssets": [{ "amount": 1, "puzzleHash": "00" }],
            "requestAssets": []
        }))
        .expect_err("unknown leg fields must be rejected");
        assert!(error.to_string().contains("unknown field"));
    }

    #[test]
    fn hidden_puzzle_hash_is_rejected() {
        for field in ["offerAssets", "requestAssets"] {
            let other = if field == "offerAssets" {
                "requestAssets"
            } else {
                "offerAssets"
            };
            let message = error_message(validate(json!({
                field: [{
                    "assetId": CAT_ID,
                    "hiddenPuzzleHash": "00".repeat(32),
                    "amount": 1000
                }],
                other: []
            })));

            assert!(message.contains("hiddenPuzzleHash"), "{message}");
        }
    }

    #[test]
    fn past_expiry_is_rejected() {
        for expires_at_second in [0, NOW - 1, NOW] {
            let message = error_message(validate(json!({
                "offerAssets": [{ "amount": 1 }],
                "requestAssets": [],
                "expiresAtSecond": expires_at_second
            })));

            assert!(message.contains("expiresAtSecond"), "{message}");
        }

        let offer = validate(json!({
            "offerAssets": [{ "amount": 1 }],
            "requestAssets": [],
            "expiresAtSecond": NOW + 1
        }))
        .expect("future expiry is valid");
        assert_eq!(offer.expires_at_second, Some(NOW + 1));
    }

    #[test]
    fn expiry_past_year_9999_is_rejected() {
        let offer = validate(json!({
            "offerAssets": [{ "amount": 1 }],
            "requestAssets": [],
            "expiresAtSecond": MAX_EXPIRES_AT_SECOND
        }))
        .expect("the last second of 9999 is valid");
        assert_eq!(offer.expires_at_second, Some(MAX_EXPIRES_AT_SECOND));

        for expires_at_second in [MAX_EXPIRES_AT_SECOND + 1, 10_000_000_000_000, u64::MAX] {
            let message = error_message(validate(json!({
                "offerAssets": [{ "amount": 1 }],
                "requestAssets": [],
                "expiresAtSecond": expires_at_second
            })));

            assert!(message.contains("9999"), "{message}");
        }
    }

    #[test]
    fn asset_kinds_are_classified() {
        let nft_id = "nft1qqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqq";
        let option_id = "option1qqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqq";

        let offer = validate(json!({
            "offerAssets": [{ "amount": 1 }, { "assetId": CAT_ID, "amount": 1 }],
            "requestAssets": [
                { "assetId": nft_id, "amount": 1 },
                { "assetId": option_id, "amount": "1" }
            ]
        }))
        .expect("valid params");

        let kinds = offer
            .offered
            .iter()
            .chain(&offer.requested)
            .map(|leg| leg.kind)
            .collect::<Vec<_>>();
        assert_eq!(
            kinds,
            [
                WalletCreateOfferApprovalAssetKind::Xch,
                WalletCreateOfferApprovalAssetKind::Cat,
                WalletCreateOfferApprovalAssetKind::Nft,
                WalletCreateOfferApprovalAssetKind::Option,
            ]
        );

        for (asset_id, amount) in [
            (nft_id, 2),
            (option_id, 2),
            ("00".repeat(32).as_str(), 1),
            ("xch", 1),
            ("did:chia:1abc", 1),
        ] {
            let result = validate(json!({
                "offerAssets": [{ "assetId": asset_id, "amount": amount }],
                "requestAssets": []
            }));
            assert!(result.is_err(), "{asset_id} x{amount} should be rejected");
        }
    }

    #[test]
    fn non_xch_assets_labelled_xch_are_flagged() {
        for (name, ticker) in [
            (None, Some("XCH")),
            (None, Some("xch")),
            (Some(" Xch "), None),
            (Some("XCH"), Some("FAKE")),
            // Invisible characters, punctuation and spacing.
            (None, Some("XCH\u{200B}")),
            (None, Some("\u{202E}XCH")),
            (None, Some("X.C.H")),
            (None, Some("X C H")),
            // Cyrillic, Greek and fullwidth lookalikes.
            (None, Some("\u{0425}\u{0421}\u{041D}")),
            (None, Some("\u{03A7}C\u{0397}")),
            (None, Some("\u{FF38}\u{FF23}\u{FF28}")),
            // Roman numerals, mathematical bold letters and small capitals.
            (None, Some("\u{2169}\u{216D}H")),
            (None, Some("\u{1D417}\u{1D402}\u{1D407}")),
            (None, Some("X\u{1D04}\u{029C}")),
            (None, Some("XC\u{04BB}")),
            // The name on testnets.
            (None, Some("TXCH")),
            (Some("\u{0422}\u{0425}CH"), None),
        ] {
            for kind in [
                WalletCreateOfferApprovalAssetKind::Cat,
                WalletCreateOfferApprovalAssetKind::Nft,
                WalletCreateOfferApprovalAssetKind::Option,
            ] {
                let asset = approval_asset_from_labels(
                    leg(kind, Some(CAT_ID)),
                    0,
                    name.map(ToString::to_string),
                    ticker.map(ToString::to_string),
                    Some(3),
                )
                .expect("labels are valid");
                assert!(asset.impersonates_xch, "{kind:?} {name:?} {ticker:?}");
            }
        }

        let real = approval_asset_from_labels(
            leg(WalletCreateOfferApprovalAssetKind::Xch, None),
            0,
            Some("Chia".to_string()),
            Some("XCH".to_string()),
            Some(12),
        )
        .expect("labels are valid");
        assert!(!real.impersonates_xch);

        let other = approval_asset_from_labels(
            leg(WalletCreateOfferApprovalAssetKind::Cat, Some(CAT_ID)),
            0,
            Some("Wrapped XCH".to_string()),
            Some("wXCH".to_string()),
            Some(3),
        )
        .expect("labels are valid");
        assert!(!other.impersonates_xch);
    }

    #[test]
    fn unknown_cats_default_to_three_decimals() {
        let unknown = approval_asset_from_labels(
            leg(WalletCreateOfferApprovalAssetKind::Cat, Some(CAT_ID)),
            0,
            None,
            None,
            None,
        )
        .expect("labels are valid");
        assert_eq!(unknown.precision, DEFAULT_CAT_PRECISION);
        assert!(!unknown.precision_known);
        assert_eq!(unknown.amount, "1000");

        let known = approval_asset_from_labels(
            leg(WalletCreateOfferApprovalAssetKind::Cat, Some(CAT_ID)),
            0,
            None,
            Some("SBX".to_string()),
            Some(4),
        )
        .expect("labels are valid");
        assert_eq!(known.precision, 4);
        assert!(known.precision_known);

        let nft = approval_asset_from_labels(
            leg(WalletCreateOfferApprovalAssetKind::Nft, Some("nft1abc")),
            0,
            None,
            None,
            None,
        )
        .expect("labels are valid");
        assert_eq!(nft.precision, 0);
        assert!(nft.precision_known);
    }

    const NFT_ID: &str = "nft1qqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqq";
    const OPTION_ID: &str = "option1qqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqq";

    #[test]
    fn repeated_assets_are_rejected() {
        for legs in [
            json!([{ "amount": 1 }, { "amount": 2 }]),
            json!([{ "amount": 1 }, { "assetId": "", "amount": 2 }]),
            json!([
                { "assetId": CAT_ID, "amount": 1 },
                { "assetId": CAT_ID, "amount": 2 }
            ]),
            json!([
                { "assetId": CAT_ID, "amount": 1 },
                { "assetId": CAT_ID.to_ascii_uppercase(), "amount": 2 }
            ]),
            // make_offer would add these up to 1 mojo with overflow checks off.
            json!([
                { "assetId": CAT_ID, "amount": u64::MAX },
                { "assetId": CAT_ID, "amount": 2 }
            ]),
            // make_offer would keep only one of each.
            json!([{ "assetId": NFT_ID, "amount": 1 }, { "assetId": NFT_ID, "amount": 1 }]),
            json!([
                { "assetId": OPTION_ID, "amount": 1 },
                { "assetId": OPTION_ID, "amount": 1 }
            ]),
        ] {
            for (field, other) in [
                ("offerAssets", "requestAssets"),
                ("requestAssets", "offerAssets"),
            ] {
                let message = error_message(validate(json!({
                    field: legs.clone(),
                    other: [],
                    "fee": 1
                })));

                assert!(
                    message.contains("more than once"),
                    "{field} {legs}: {message}"
                );
            }
        }
    }

    #[test]
    fn cat_ids_are_lowercased() {
        let offer = validate(json!({
            "offerAssets": [{ "assetId": CAT_ID.to_ascii_uppercase(), "amount": 1 }],
            "requestAssets": [{ "amount": 1 }]
        }))
        .expect("valid params");

        assert_eq!(offer.offered[0].asset_id.as_deref(), Some(CAT_ID));
        assert_eq!(
            offer.to_request().offered_assets[0].asset_id.as_deref(),
            Some(CAT_ID)
        );
    }

    fn royalties() -> MakeOfferRoyalties {
        MakeOfferRoyalties {
            xch: 30,
            cats: [(CAT_ID.to_string(), 5)].into_iter().collect(),
        }
    }

    #[test]
    fn royalties_are_shown_on_the_offered_xch_and_cats() {
        let offer = validate(json!({
            "offerAssets": [{ "amount": 1000 }, { "assetId": CAT_ID, "amount": 100 }],
            "requestAssets": [{ "assetId": NFT_ID, "amount": 1 }]
        }))
        .expect("valid params");
        let royalties = royalties();

        let royalty_by_leg = offer
            .offered
            .iter()
            .chain(&offer.requested)
            .map(|leg| leg_royalty(leg, &royalties))
            .collect::<Vec<_>>();
        assert_eq!(royalty_by_leg, [30, 5, 0]);

        let xch = approval_asset_from_labels(offer.offered[0].clone(), 30, None, None, None)
            .expect("labels are valid");
        assert_eq!(xch.amount, "1000");
        assert_eq!(xch.royalty, "30");
        assert_eq!(xch.total, "1030");

        let nft = approval_asset_from_labels(offer.requested[0].clone(), 0, None, None, None)
            .expect("labels are valid");
        assert_eq!(nft.royalty, "0");
        assert_eq!(nft.total, "1");
    }

    #[test]
    fn a_total_over_u64_is_rejected() {
        let mut xch = leg(WalletCreateOfferApprovalAssetKind::Xch, None);
        xch.amount = u64::MAX;

        assert!(approval_asset_from_labels(xch, 1, None, None, None).is_err());
    }
}
