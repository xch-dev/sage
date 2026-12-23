use std::collections::HashSet;

use async_trait::async_trait;
use sage::{Error as SageError, MakeOfferRoyalties, Sage};
use sage_api::{
    Amount, ErrorKind, GetNft, GetOption, GetToken, MakeOffer, MakeOfferResponse, OfferAmount,
};
use serde::{Deserialize, Serialize};
use specta::Type;
use unicode_normalization::UnicodeNormalization;

use crate::{
    BridgeApprovalRequestResult, BridgeContext, BridgeHandleResult, BridgeMethod,
    BridgeMethodCapability, BridgeMethodHandleError, BridgeTools, RustBridgeApprovalBody,
    RustBridgeApprovalRequest, RustBridgeApprovalResponse, RustBridgeRequest, UserBridgeCapability,
    parse_required_params, unix_timestamp_ms,
};

#[derive(Debug, Clone, Copy)]
pub struct WalletCreateOffer;

#[derive(Debug, Clone, Deserialize, Serialize, Type)]
#[serde(untagged)]
pub enum WalletCreateOfferAmount {
    String(String),
    Number(u64),
}

impl WalletCreateOfferAmount {
    /// The amount as an integer number of mojos, so the approval shows exactly
    /// what the wallet will be asked to offer or request.
    fn mojos(&self) -> Result<u64, BridgeMethodHandleError> {
        match self {
            Self::Number(value) => Ok(*value),
            Self::String(value) => {
                if value.is_empty() || !value.bytes().all(|byte| byte.is_ascii_digit()) {
                    return Err(BridgeMethodHandleError::invalid_request(format!(
                        "amount must be an integer number of mojos: {value:?}"
                    )));
                }

                value.parse::<u64>().map_err(|_| {
                    BridgeMethodHandleError::invalid_request(format!(
                        "amount is out of range: {value}"
                    ))
                })
            }
        }
    }
}

/// One asset leg of an offer. An empty or missing `assetId` is XCH; otherwise it
/// is a CAT asset id, an NFT id or an option id, as `chia_createOffer` accepts.
#[derive(Debug, Clone, Deserialize, Serialize, Type)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WalletCreateOfferAsset {
    #[serde(default)]
    pub asset_id: Option<String>,
    /// Accepted only so it can be refused with a clear error: Sage looks up a
    /// requested CAT's hidden puzzle hash itself, and an app must not be able to
    /// swap in a revocable variant of the CAT the user thinks they are receiving.
    #[serde(default, skip_serializing)]
    #[specta(skip)]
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
#[derive(Debug, Clone, Deserialize, Serialize, Type)]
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
    /// never expires, or that expires after 7 days if the wallet is a vault.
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
const MAX_EXPIRES_AT_SECOND: u64 = 253_402_300_799;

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
    /// The fee for splitting the offered coins first, in mojos, if the offer splits them.
    pub pre_split_fee: Option<String>,
    /// Whether a vault first moves what it offers into coins that are set aside for the offer.
    pub reserves_coins: bool,
    pub expires_at_second: Option<u64>,
}

#[derive(Debug, Clone)]
struct ValidatedLeg {
    kind: WalletCreateOfferApprovalAssetKind,
    asset_id: Option<String>,
    amount: u64,
}

#[derive(Debug, Clone)]
struct ValidatedOffer {
    offered: Vec<ValidatedLeg>,
    requested: Vec<ValidatedLeg>,
    fee: u64,
    pre_split_fee: Option<u64>,
    /// Whether a vault sets coins aside for it.
    reserves_coins: bool,
    expires_at_second: Option<u64>,
}

/// Classifies an asset id by its form. `make_offer` does the full parsing; this
/// only decides how the approval labels and looks up the asset, and refuses ids
/// that `make_offer` could not accept or that would read as XCH.
fn asset_kind(
    asset_id: Option<&str>,
    field: &str,
) -> Result<WalletCreateOfferApprovalAssetKind, BridgeMethodHandleError> {
    let Some(asset_id) = asset_id else {
        return Ok(WalletCreateOfferApprovalAssetKind::Xch);
    };

    if asset_id.len() == 64 && asset_id.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        // The all-zero asset id is how the wallet stores XCH itself, so the
        // approval would label it as XCH while the offer treats it as a CAT.
        if asset_id.bytes().all(|byte| byte == b'0') {
            return Err(BridgeMethodHandleError::invalid_request(format!(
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

    Err(BridgeMethodHandleError::invalid_request(format!(
        "{field} assetId must be empty for XCH, a CAT asset id, an NFT id or an option id: {asset_id:?}"
    )))
}

fn validate_legs(
    legs: &[WalletCreateOfferAsset],
    field: &str,
) -> Result<Vec<ValidatedLeg>, BridgeMethodHandleError> {
    // make_offer adds up repeated XCH and CAT entries and keeps one of each repeated NFT or
    // option, so a list with repeats would sign something other than the approval shows.
    let mut seen = HashSet::new();

    legs.iter()
        .map(|leg| {
            if leg.hidden_puzzle_hash.is_some() {
                return Err(BridgeMethodHandleError::invalid_request(format!(
                    "{field} hiddenPuzzleHash is not supported: Sage uses the hidden puzzle \
                     hash it already knows for a CAT, so remove hiddenPuzzleHash"
                )));
            }

            // Asset ids are case-insensitive, so they're compared and passed on in lowercase.
            let asset_id = leg.asset_id().map(|id| id.to_ascii_lowercase());
            let kind = asset_kind(asset_id.as_deref(), field)?;
            let amount = leg.amount.mojos()?;

            if !seen.insert(asset_id.clone()) {
                return Err(BridgeMethodHandleError::invalid_request(format!(
                    "{field} lists {} more than once; give each asset one entry",
                    asset_id.as_deref().unwrap_or("XCH")
                )));
            }

            if amount == 0 {
                return Err(BridgeMethodHandleError::invalid_request(format!(
                    "{field} amounts must be greater than zero"
                )));
            }

            if matches!(
                kind,
                WalletCreateOfferApprovalAssetKind::Nft
                    | WalletCreateOfferApprovalAssetKind::Option
            ) && amount != 1
            {
                return Err(BridgeMethodHandleError::invalid_request(format!(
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

fn validate_params(
    params: &WalletCreateOfferParams,
    now_seconds: u64,
) -> Result<ValidatedOffer, BridgeMethodHandleError> {
    if params.offer_assets.is_empty() && params.request_assets.is_empty() {
        return Err(BridgeMethodHandleError::invalid_request(
            "an offer must offer or request at least one asset",
        ));
    }

    if let Some(expires_at_second) = params.expires_at_second
        && expires_at_second <= now_seconds
    {
        return Err(BridgeMethodHandleError::invalid_request(format!(
            "expiresAtSecond is in the past: {expires_at_second}"
        )));
    }

    if let Some(expires_at_second) = params.expires_at_second
        && expires_at_second > MAX_EXPIRES_AT_SECOND
    {
        return Err(BridgeMethodHandleError::invalid_request(format!(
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
        reserves_coins: false,
        pre_split_fee: params
            .pre_split_fee
            .as_ref()
            .map(WalletCreateOfferAmount::mojos)
            .transpose()?,
        expires_at_second: params.expires_at_second,
    };

    // As make_offer requires, so the app hears about it before the user is asked to approve.
    if offer.offered.is_empty() && offer.fee == 0 {
        return Err(BridgeMethodHandleError::invalid_request(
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
        return Err(BridgeMethodHandleError::invalid_request(
            "preSplitFee needs an offered XCH or CAT, or a fee, since there are no coins to split",
        ));
    }

    Ok(offer)
}

fn now_seconds() -> u64 {
    u64::try_from(unix_timestamp_ms() / 1000).unwrap_or(0)
}

fn offer_amounts(legs: &[ValidatedLeg]) -> Vec<OfferAmount> {
    legs.iter()
        .map(|leg| OfferAmount {
            asset_id: leg.asset_id.clone(),
            // Never taken from the app: make_offer looks up a requested CAT's
            // hidden puzzle hash itself when this is None.
            hidden_puzzle_hash: None,
            amount: Amount::Number(leg.amount),
        })
        .collect()
}

impl ValidatedOffer {
    fn to_request(&self) -> MakeOffer {
        MakeOffer {
            require_explicit_terms: false,
            requested_assets: offer_amounts(&self.requested),
            offered_assets: offer_amounts(&self.offered),
            fee: Amount::Number(self.fee),
            receive_address: None,
            expires_at_second: self.expires_at_second,
            never_expires: None,
            // Import it, so the offer is listed on the Offers page, can be cancelled
            // there, and its coins are reserved like any offer made in Sage.
            auto_import: true,
            coin_ids: None,
            confirmed_handles: Vec::new(),
            // A fixed fee, so the approval shows exactly what the split may cost.
            pre_split_fee: self.pre_split_fee.map(Amount::Number),
            pre_split_fee_per_cost: None,
            // What the approval showed, even if the vault's default has changed since.
            reserve_coins: Some(self.reserves_coins),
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

async fn offer_royalties(
    tools: &BridgeTools<'_>,
    offer: &ValidatedOffer,
) -> Result<MakeOfferRoyalties, BridgeMethodHandleError> {
    tools
        .app_state
        .read()
        .await
        .make_offer_royalties(offer.to_request())
        .await
        .map_err(|err| make_offer_error("wallet.createOffer", err))
}

/// Reports a failure to make or price the offer. Errors caused by the request itself, such as an
/// NFT id that can't be found, are the app's to fix and are reported as invalid requests.
fn make_offer_error(method: &str, err: SageError) -> BridgeMethodHandleError {
    match err {
        SageError::OfferRoyaltiesChanged => BridgeMethodHandleError::invalid_request(
            "the offer's royalties changed after it was approved; request it again",
        ),
        err if matches!(err.kind(), ErrorKind::Api | ErrorKind::NotFound) => {
            BridgeMethodHandleError::invalid_request(format!("{method}: {err}"))
        }
        err => BridgeMethodHandleError::internal_error(format!("{method} failed: {err}")),
    }
}

/// The royalties the user approved, rebuilt from the approval's offered assets, which carry
/// the royalty [`Sage::make_offer_royalties`] returned for each. They are passed to
/// [`Sage::make_offer_with_royalties`], which refuses to make an offer that pays anything else.
///
/// [`Sage::make_offer_royalties`]: sage::Sage::make_offer_royalties
/// [`Sage::make_offer_with_royalties`]: sage::Sage::make_offer_with_royalties
fn approved_royalties(
    summary: &WalletCreateOfferApprovalSummary,
) -> Result<MakeOfferRoyalties, BridgeMethodHandleError> {
    let mut royalties = MakeOfferRoyalties::default();

    for asset in &summary.offered {
        let royalty = asset.royalty.parse::<u64>().map_err(|_| {
            BridgeMethodHandleError::internal_error(format!(
                "the approved royalty is not an amount: {:?}",
                asset.royalty
            ))
        })?;

        if royalty == 0 {
            continue;
        }

        match (asset.kind, &asset.asset_id) {
            (WalletCreateOfferApprovalAssetKind::Xch, _) => royalties.xch = royalty,
            (WalletCreateOfferApprovalAssetKind::Cat, Some(asset_id)) => {
                royalties.cats.insert(asset_id.clone(), royalty);
            }
            (
                WalletCreateOfferApprovalAssetKind::Cat
                | WalletCreateOfferApprovalAssetKind::Nft
                | WalletCreateOfferApprovalAssetKind::Option,
                _,
            ) => {
                return Err(BridgeMethodHandleError::internal_error(
                    "only offered XCH and CATs with an asset id pay royalties",
                ));
            }
        }
    }

    Ok(royalties)
}

/// Folds the Cyrillic, Greek and small capital lookalikes of the letters in "XCH" to them.
/// Fullwidth, mathematical and Roman numeral forms are folded by NFKC first.
fn fold_xch_lookalike(c: char) -> char {
    match c {
        'Х' | 'х' | 'Χ' | 'χ' => 'x',
        'С' | 'с' | 'Ϲ' | 'ϲ' | 'ᴄ' => 'c',
        'Н' | 'н' | 'Η' | 'һ' | 'ʜ' => 'h',
        c => c,
    }
}

/// The approval for an offer, with its offered and requested assets already labelled. Every
/// fee the offer may pay is part of it.
fn approval_summary(
    offer: &ValidatedOffer,
    offered: Vec<WalletCreateOfferApprovalAsset>,
    requested: Vec<WalletCreateOfferApprovalAsset>,
) -> WalletCreateOfferApprovalSummary {
    WalletCreateOfferApprovalSummary {
        offered,
        requested,
        fee: offer.fee.to_string(),
        pre_split_fee: offer.pre_split_fee.map(|fee| fee.to_string()),
        reserves_coins: offer.reserves_coins,
        expires_at_second: offer.expires_at_second,
    }
}

/// The offer with what the user was shown, which may say more than the app did.
fn approved_offer(
    params: &WalletCreateOfferParams,
    summary: &WalletCreateOfferApprovalSummary,
    now: u64,
) -> Result<ValidatedOffer, BridgeMethodHandleError> {
    Ok(ValidatedOffer {
        expires_at_second: summary.expires_at_second,
        reserves_coins: summary.reserves_coins,
        ..validate_params(params, now)?
    })
}

/// Whether a label reads as "XCH", ignoring case, spaces, punctuation and invisible characters
/// such as zero-width spaces, and with lookalike letters folded.
fn is_xch_label(label: Option<&str>) -> bool {
    label.is_some_and(|label| {
        label
            .nfkc()
            .filter(|c| c.is_alphanumeric())
            .map(fold_xch_lookalike)
            .collect::<String>()
            .eq_ignore_ascii_case("xch")
    })
}

fn approval_asset_from_labels(
    leg: ValidatedLeg,
    royalty: u64,
    name: Option<String>,
    ticker: Option<String>,
    precision: Option<u8>,
) -> Result<WalletCreateOfferApprovalAsset, BridgeMethodHandleError> {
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
        BridgeMethodHandleError::invalid_request(format!(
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

/// Who can take a CAT back, going by what the wallet knows about it. `make_offer` requests the CAT
/// with the same terms.
async fn revocation_address(
    sage: &Sage,
    kind: WalletCreateOfferApprovalAssetKind,
    asset_id: Option<&String>,
) -> Result<Option<String>, BridgeMethodHandleError> {
    if kind != WalletCreateOfferApprovalAssetKind::Cat {
        return Ok(None);
    }

    let response = sage
        .get_token(GetToken {
            asset_id: asset_id.cloned(),
        })
        .await
        .map_err(|err| make_offer_error("wallet.createOffer", err))?;

    Ok(response.token.and_then(|token| token.revocation_address))
}

/// Checks that whoever can take back the requested CATs is still what the user approved.
async fn approved_request(
    sage: &Sage,
    summary: &WalletCreateOfferApprovalSummary,
    mut request: MakeOffer,
) -> Result<MakeOffer, BridgeMethodHandleError> {
    request.require_explicit_terms = true;
    if summary.requested.len() != request.requested_assets.len() {
        return Err(BridgeMethodHandleError::invalid_request(
            "requested assets changed",
        ));
    }
    for (asset, leg) in summary.requested.iter().zip(&mut request.requested_assets) {
        let current = revocation_address(sage, asset.kind, asset.asset_id.as_ref()).await?;

        if asset.asset_id != leg.asset_id || current != asset.revocation_address {
            return Err(BridgeMethodHandleError::invalid_request(
                "who can take back a requested CAT changed after the offer was approved; request \
                 it again",
            ));
        }
        // Keep the exact terms through the wait for the spend lock.
        leg.hidden_puzzle_hash = current
            .map(|address| sage.parse_address(address).map(hex::encode))
            .transpose()
            .map_err(|err| make_offer_error("wallet.createOffer", err))?;
    }

    Ok(request)
}

async fn approval_asset(
    tools: &BridgeTools<'_>,
    leg: ValidatedLeg,
    royalty: u64,
) -> Result<WalletCreateOfferApprovalAsset, BridgeMethodHandleError> {
    // Labels are best effort: a CAT, NFT or option the wallet has never seen has
    // no record, and the approval then shows its kind and id.
    let app_state = tools.app_state.read().await;

    let (name, ticker, precision) = match leg.kind {
        WalletCreateOfferApprovalAssetKind::Xch | WalletCreateOfferApprovalAssetKind::Cat => {
            let token = app_state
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
                Some(nft_id) => app_state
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
                Some(option_id) => app_state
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

    drop(app_state);

    approval_asset_from_labels(leg, royalty, name, ticker, precision)
}

#[async_trait]
impl BridgeMethod for WalletCreateOffer {
    fn name(&self) -> &'static str {
        "wallet.createOffer"
    }

    // Its own capability, so an app that only makes offers isn't granted signing
    // of arbitrary coin spends. Every offer still needs per-request approval.
    fn capability(&self) -> BridgeMethodCapability {
        BridgeMethodCapability::user(UserBridgeCapability::WalletCreateOffer)
    }

    fn requires_signing(&self) -> bool {
        true
    }

    fn binds_approval_to_wallet(&self) -> bool {
        true
    }

    async fn prepare_approval(
        &self,
        _ctx: BridgeContext<'_>,
        tools: BridgeTools<'_>,
        request: &RustBridgeRequest,
    ) -> BridgeApprovalRequestResult {
        let params: WalletCreateOfferParams = parse_required_params(self, request)?;
        let mut offer = validate_params(&params, now_seconds())?;
        // A vault's offers expire by default, which the approval has to show.
        offer.expires_at_second = tools
            .app_state
            .read()
            .await
            .offer_expiration(offer.expires_at_second, false)
            .map_err(|err| make_offer_error(self.name(), err))?;
        offer.reserves_coins = tools
            .app_state
            .read()
            .await
            .reserves_offer_coins(None)
            .await
            .map_err(|err| make_offer_error(self.name(), err))?;
        // Requesting a royalty NFT makes the offer pay its royalty on top of the offered XCH and
        // CATs, so the approval shows those totals rather than the app's amounts alone.
        let royalties = offer_royalties(&tools, &offer).await?;

        let mut offered = Vec::with_capacity(offer.offered.len());
        for leg in &offer.offered {
            let royalty = leg_royalty(leg, &royalties);
            offered.push(approval_asset(&tools, leg.clone(), royalty).await?);
        }

        let mut requested = Vec::with_capacity(offer.requested.len());
        for leg in &offer.requested {
            let mut asset = approval_asset(&tools, leg.clone(), 0).await?;
            let sage = tools.app_state.read().await;
            asset.revocation_address =
                revocation_address(&sage, leg.kind, leg.asset_id.as_ref()).await?;
            requested.push(asset);
        }

        Ok(Some(RustBridgeApprovalRequest {
            body: RustBridgeApprovalBody::CreateOffer {
                summary: approval_summary(&offer, offered, requested),
            },
        }))
    }

    async fn handle_approved(
        &self,
        approval: &RustBridgeApprovalRequest,
        _ctx: BridgeContext<'_>,
        tools: BridgeTools<'_>,
        request: &RustBridgeRequest,
        response: Option<&RustBridgeApprovalResponse>,
    ) -> BridgeHandleResult {
        if response.is_some() {
            return Err(BridgeMethodHandleError::invalid_request(format!(
                "{} does not accept approval response data",
                self.name()
            )));
        }

        let RustBridgeApprovalBody::CreateOffer { summary } = &approval.body else {
            return Err(BridgeMethodHandleError::invalid_request(format!(
                "{} approval does not match the request",
                self.name()
            )));
        };

        // The offer is only made if it pays the royalties the user approved, checked against
        // the lookup it's built from.
        let royalties = approved_royalties(summary)?;
        let params: WalletCreateOfferParams = parse_required_params(self, request)?;
        let offer = approved_offer(&params, summary, now_seconds())?;

        let sage = tools.lock_wallet().await?;

        let request = approved_request(&sage, summary, offer.to_request()).await?;

        let response = sage
            .make_offer_with_royalties(request, &royalties)
            .await
            .map_err(|err| make_offer_error(self.name(), err))?;

        Ok(Box::new(WalletCreateOfferResult::from(response)))
    }

    async fn handle(
        &self,
        _ctx: BridgeContext<'_>,
        _tools: BridgeTools<'_>,
        _request: &RustBridgeRequest,
    ) -> BridgeHandleResult {
        // Every offer is approved, which is what fixes the royalties it may pay, so this can't
        // be reached. Making the offer here would skip that check.
        Err(BridgeMethodHandleError::invalid_request(format!(
            "{} requires approval",
            self.name()
        )))
    }
}

#[cfg(test)]
mod tests {
    use rustls::crypto::aws_lc_rs::default_provider;
    use sage_api::ImportWallet;
    use serde_json::json;
    use tempfile::TempDir;

    use super::*;

    const NOW: u64 = 1_800_000_000;
    const CAT_ID: &str = "a628c1c2c6fcb74d53746157e438e108eab5c0bb3e5c80ff9b1910b3e4832913";

    fn params(value: serde_json::Value) -> WalletCreateOfferParams {
        serde_json::from_value(value).expect("params should decode")
    }

    fn validate(value: serde_json::Value) -> Result<ValidatedOffer, BridgeMethodHandleError> {
        validate_params(&params(value), NOW)
    }

    fn error_message(result: Result<ValidatedOffer, BridgeMethodHandleError>) -> String {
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

    /// A vault's offers expire and can reserve coins without the app asking for it.
    #[test]
    fn create_offer_makes_what_was_approved() {
        let params = params(json!({
            "offerAssets": [{ "assetId": "", "amount": 1000 }],
            "requestAssets": [{ "assetId": CAT_ID, "amount": "250" }],
        }));
        let mut shown = validate_params(&params, NOW).expect("valid params");
        assert_eq!(shown.expires_at_second, None);
        shown.expires_at_second = Some(NOW + 100);
        shown.reserves_coins = true;
        let summary = approval_summary(&shown, Vec::new(), Vec::new());

        let request = approved_offer(&params, &summary, NOW)
            .expect("valid params")
            .to_request();
        assert_eq!(request.expires_at_second, Some(NOW + 100));
        assert_eq!(request.reserve_coins, Some(true));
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
                &validate(params).expect("valid params"),
                Vec::new(),
                Vec::new(),
            )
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

    const OTHER_CAT_ID: &str = "b628c1c2c6fcb74d53746157e438e108eab5c0bb3e5c80ff9b1910b3e4832913";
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

    #[test]
    fn approved_royalties_round_trip_through_the_approval() {
        let offer = validate(json!({
            "offerAssets": [
                { "amount": 1000 },
                { "assetId": CAT_ID, "amount": 100 },
                { "assetId": OTHER_CAT_ID, "amount": 100 }
            ],
            "requestAssets": [{ "assetId": NFT_ID, "amount": 1 }]
        }))
        .expect("valid params");

        let summary = |royalties: &MakeOfferRoyalties| WalletCreateOfferApprovalSummary {
            offered: offer
                .offered
                .iter()
                .map(|leg| {
                    approval_asset_from_labels(
                        leg.clone(),
                        leg_royalty(leg, royalties),
                        None,
                        None,
                        None,
                    )
                    .expect("labels are valid")
                })
                .collect(),
            requested: Vec::new(),
            fee: "0".to_string(),
            pre_split_fee: None,
            reserves_coins: false,
            expires_at_second: None,
        };

        // OTHER_CAT_ID pays no royalty, and isn't listed, as make_offer_royalties leaves it out.
        let royalties = royalties();
        assert_eq!(
            approved_royalties(&summary(&royalties)).expect("valid approval"),
            royalties
        );

        let none = MakeOfferRoyalties::default();
        assert_eq!(
            approved_royalties(&summary(&none)).expect("valid approval"),
            none
        );
    }

    #[test]
    fn approved_royalties_reject_a_royalty_on_an_nft() {
        let mut nft = approval_asset_from_labels(
            leg(WalletCreateOfferApprovalAssetKind::Nft, Some(NFT_ID)),
            0,
            None,
            None,
            None,
        )
        .expect("labels are valid");
        nft.royalty = "1".to_string();

        let summary = WalletCreateOfferApprovalSummary {
            offered: vec![nft],
            requested: Vec::new(),
            fee: "0".to_string(),
            pre_split_fee: None,
            reserves_coins: false,
            expires_at_second: None,
        };
        assert!(approved_royalties(&summary).is_err());
    }

    #[tokio::test]
    async fn a_requested_cat_keeps_the_terms_that_were_approved() {
        let _ = default_provider().install_default();

        let dir = TempDir::new().unwrap();
        let mut sage = Sage::new(dir.path(), true);
        // Real nodes should never be connected to.
        sage.config.network.target_peers = 0;
        sage.config.network.discover_peers = false;
        sage.config.network.default_network = "testnet11".to_string();
        let _events = sage.initialize().await.expect("failed to initialize Sage");
        sage.import_wallet(ImportWallet {
            name: "Test".to_string(),
            key: format!("{}about", "abandon ".repeat(11)),
            derivation_index: 0,
            hardened: None,
            unhardened: None,
            save_secrets: true,
            login: true,
            emoji: None,
        })
        .await
        .expect("failed to import a wallet");

        let offer = validate(json!({
            "offerAssets": [{ "amount": 1000 }],
            "requestAssets": [{ "assetId": CAT_ID, "amount": 250 }]
        }))
        .unwrap();
        let requested =
            approval_asset_from_labels(offer.requested[0].clone(), 0, None, None, None).unwrap();
        let mut summary = approval_summary(&offer, Vec::new(), vec![requested]);

        // The wallet doesn't know the CAT, so it would be requested as one that isn't revocable.
        assert!(
            approved_request(&sage, &summary, offer.to_request())
                .await
                .is_ok()
        );

        let asset_id = hex::decode(CAT_ID).unwrap().try_into().unwrap();
        let hidden_puzzle_hash = [7; 32].into();
        sage.cache_cat(asset_id, Some(hidden_puzzle_hash))
            .await
            .unwrap();
        let error = approved_request(&sage, &summary, offer.to_request())
            .await
            .unwrap_err();
        assert!(format!("{error:?}").contains("request it again"));

        let kind = WalletCreateOfferApprovalAssetKind::Cat;
        let address = revocation_address(&sage, kind, Some(&CAT_ID.to_string()))
            .await
            .unwrap();
        assert!(address.is_some());
        summary.requested[0].revocation_address = address;
        let request = approved_request(&sage, &summary, offer.to_request())
            .await
            .unwrap();
        assert!(request.require_explicit_terms);
        assert_eq!(
            request.requested_assets[0].hidden_puzzle_hash,
            Some(hex::encode(hidden_puzzle_hash))
        );
    }
}
