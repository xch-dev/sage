use async_trait::async_trait;
use sage::Sage;
use sage_api::{Amount, GetToken, MakePartialOffer, MakePartialOfferResponse, OfferAmount};
use serde::{Deserialize, Serialize};
use specta::Type;

use super::create_offer::{
    ValidatedLeg, WalletCreateOfferAmount, WalletCreateOfferApprovalAsset,
    WalletCreateOfferApprovalAssetKind, WalletCreateOfferAsset, approval_asset_from_labels,
    make_offer_error, now_seconds, validate_expiry, validate_legs,
};
use crate::{
    BridgeApprovalRequestResult, BridgeContext, BridgeHandleResult, BridgeMethod,
    BridgeMethodCapability, BridgeMethodHandleError, BridgeTools, RustBridgeApprovalBody,
    RustBridgeApprovalRequest, RustBridgeApprovalResponse, RustBridgeRequest, UserBridgeCapability,
    parse_required_params,
};

#[derive(Debug, Clone, Copy)]
pub struct WalletCreatePartialOffer;

/// Mirrors the `WalletConnect` command `chia_createPartialOffer`.
#[derive(Debug, Clone, Deserialize, Serialize, Type)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WalletCreatePartialOfferParams {
    /// The XCH or CAT to lock in the offer.
    pub offer_asset: WalletCreateOfferAsset,
    /// The XCH or non-revocable CAT requested for the whole offer. This sets the price.
    pub request_asset: WalletCreateOfferAsset,
    /// Minimum payment in mojos, defaulting to 1. A fill must also release at least one mojo.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_request_amount: Option<WalletCreateOfferAmount>,
    /// The network fee that each fill must pay, in mojos.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub required_fee: Option<WalletCreateOfferAmount>,
    /// The fee of the transaction that locks the offered amount on chain, in mojos.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fee: Option<WalletCreateOfferAmount>,
    /// Unix time in seconds after which the offer can't be filled. It must be in the future; omit
    /// it for an offer that never expires. What's left stays locked until the user cancels the
    /// offer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at_second: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct WalletCreatePartialOfferResult {
    /// The offer string, starting with `partial1`. It can't be filled until the transaction is
    /// confirmed.
    pub offer: String,
    /// The offer's id, which is the id of its first coin.
    pub id: String,
    /// The transaction that creates the offer's coin.
    pub transaction_id: String,
}

impl From<MakePartialOfferResponse> for WalletCreatePartialOfferResult {
    fn from(response: MakePartialOfferResponse) -> Self {
        Self {
            offer: response.offer,
            id: response.offer_id,
            transaction_id: response.transaction_id,
        }
    }
}

#[derive(Debug, Clone, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct WalletCreatePartialOfferApprovalSummary {
    // Retained with the pending request, never supplied by the app or the approval UI.
    #[serde(skip_serializing)]
    #[specta(skip)]
    wallet: ApprovalWallet,
    pub offered: WalletCreateOfferApprovalAsset,
    pub requested: WalletCreateOfferApprovalAsset,
    /// The address that can take the requested CAT back, if the wallet knows it as revocable.
    pub requested_revocation_address: Option<String>,
    /// Smallest payment in mojos that can fill the offer when it is created.
    pub smallest_fill: String,
    /// The network fee that each fill must pay, in mojos.
    pub required_fee: Option<String>,
    pub fee: String,
    pub fee_ticker: String,
    pub fee_precision: u8,
    pub expires_at_second: Option<u64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ApprovalWallet {
    fingerprint: u32,
    genesis_challenge: [u8; 32],
}

impl ApprovalWallet {
    fn current(sage: &Sage) -> Result<Self, BridgeMethodHandleError> {
        // A failed network change can leave the previous wallet loaded.
        let wallet = sage
            .wallet()
            .ok()
            .filter(|wallet| wallet.genesis_challenge == sage.network().genesis_challenge)
            .ok_or_else(BridgeMethodHandleError::wallet_changed)?;
        Ok(Self {
            fingerprint: wallet.fingerprint,
            genesis_challenge: wallet.genesis_challenge.into(),
        })
    }
}

#[derive(Debug, Clone)]
struct ValidatedPartialOffer {
    offered: ValidatedLeg,
    requested: ValidatedLeg,
    min_request_amount: Option<u64>,
    required_fee: Option<u64>,
    fee: u64,
    expires_at_second: Option<u64>,
}

fn validate_fungible_leg(
    asset: &WalletCreateOfferAsset,
    field: &str,
) -> Result<ValidatedLeg, BridgeMethodHandleError> {
    let leg = validate_legs(std::slice::from_ref(asset), field)?
        .pop()
        .ok_or_else(|| BridgeMethodHandleError::internal_error("a leg went missing"))?;

    match leg.kind {
        WalletCreateOfferApprovalAssetKind::Xch | WalletCreateOfferApprovalAssetKind::Cat => {
            Ok(leg)
        }
        WalletCreateOfferApprovalAssetKind::Nft | WalletCreateOfferApprovalAssetKind::Option => {
            Err(BridgeMethodHandleError::invalid_request(format!(
                "{field} must be XCH or a CAT, since only those can be traded a part at a time"
            )))
        }
    }
}

fn validate_params(
    params: &WalletCreatePartialOfferParams,
    now_seconds: u64,
) -> Result<ValidatedPartialOffer, BridgeMethodHandleError> {
    validate_expiry(params.expires_at_second, now_seconds)?;

    let offered = validate_fungible_leg(&params.offer_asset, "offerAsset")?;
    let requested = validate_fungible_leg(&params.request_asset, "requestAsset")?;

    if offered.asset_id == requested.asset_id {
        return Err(BridgeMethodHandleError::invalid_request(
            "offerAsset and requestAsset must be different assets",
        ));
    }

    let mojos = |amount: &Option<WalletCreateOfferAmount>| {
        amount
            .as_ref()
            .map(WalletCreateOfferAmount::mojos)
            .transpose()
    };

    let min_request_amount = mojos(&params.min_request_amount)?;

    if min_request_amount.is_some_and(|min| min == 0 || min > requested.amount) {
        return Err(BridgeMethodHandleError::invalid_request(
            "minRequestAmount must be from 1 mojo to the requested amount",
        ));
    }

    Ok(ValidatedPartialOffer {
        offered,
        requested,
        min_request_amount,
        required_fee: mojos(&params.required_fee)?.filter(|fee| *fee > 0),
        fee: mojos(&params.fee)?.unwrap_or(0),
        expires_at_second: params.expires_at_second,
    })
}

fn offer_amount(leg: &ValidatedLeg) -> OfferAmount {
    OfferAmount {
        asset_id: leg.asset_id.clone(),
        // Never taken from the app: the wallet uses the hidden puzzle hash it knows for the CAT.
        hidden_puzzle_hash: None,
        amount: Amount::Number(leg.amount),
    }
}

impl ValidatedPartialOffer {
    fn smallest_fill(&self) -> u64 {
        // Payouts round down. Both amounts were validated as positive.
        self.requested
            .amount
            .div_ceil(self.offered.amount)
            .max(self.min_request_amount.unwrap_or(1))
    }

    fn to_request(&self) -> MakePartialOffer {
        MakePartialOffer {
            offered_asset: offer_amount(&self.offered),
            requested_asset: offer_amount(&self.requested),
            min_requested_amount: self.min_request_amount.map(Amount::Number),
            required_fee: self.required_fee.map(Amount::Number),
            expires_at_second: self.expires_at_second,
            // A fixed fee, so the approval shows exactly what is paid.
            fee: Amount::Number(self.fee),
            fee_per_cost: None,
            coin_ids: None,
        }
    }

    async fn approval_summary(
        &self,
        sage: &Sage,
    ) -> Result<WalletCreatePartialOfferApprovalSummary, BridgeMethodHandleError> {
        let wallet = ApprovalWallet::current(sage)?;
        let (offered, _) = partial_asset(sage, &self.offered).await?;
        let (requested, requested_revocation_address) =
            partial_asset(sage, &self.requested).await?;
        Ok(WalletCreatePartialOfferApprovalSummary {
            wallet,
            offered,
            requested,
            requested_revocation_address,
            fee_ticker: sage.network().ticker.clone(),
            fee_precision: sage.network().precision,
            smallest_fill: self.smallest_fill().to_string(),
            required_fee: self.required_fee.map(|fee| fee.to_string()),
            fee: self.fee.to_string(),
            expires_at_second: self.expires_at_second,
        })
    }

    async fn make_approved(
        &self,
        sage: &Sage,
        summary: &WalletCreatePartialOfferApprovalSummary,
    ) -> Result<WalletCreatePartialOfferResult, BridgeMethodHandleError> {
        // The same key can hold funds on multiple networks. Keep the read guard
        // from this check through signing so neither wallet nor network can change.
        if ApprovalWallet::current(sage)? != summary.wallet {
            return Err(BridgeMethodHandleError::wallet_changed());
        }
        if summary.requested_revocation_address.is_some() {
            return Err(make_offer_error(
                WalletCreatePartialOffer.name(),
                sage::Error::RevocableAppPayment,
            ));
        }
        sage.make_app_partial_offer(self.to_request())
            .await
            .map(Into::into)
            .map_err(|err| make_offer_error(WalletCreatePartialOffer.name(), err))
    }
}

// Read the label and revocation terms from the same token record. An unknown
// CAT can still be identified by id, but a failed lookup must stop approval.
async fn partial_asset(
    sage: &Sage,
    leg: &ValidatedLeg,
) -> Result<(WalletCreateOfferApprovalAsset, Option<String>), BridgeMethodHandleError> {
    let token = sage
        .get_token(GetToken {
            asset_id: leg.asset_id.clone(),
        })
        .await
        .map_err(|err| make_offer_error(WalletCreatePartialOffer.name(), err))?
        .token;
    let (name, ticker, precision, revocation) = match token {
        Some(token) => (
            token.name,
            token.ticker,
            Some(token.precision),
            token.revocation_address,
        ),
        None => (None, None, None, None),
    };
    Ok((
        approval_asset_from_labels(leg.clone(), 0, name, ticker, precision)?,
        revocation,
    ))
}

#[async_trait]
impl BridgeMethod for WalletCreatePartialOffer {
    fn name(&self) -> &'static str {
        "wallet.createPartialOffer"
    }

    // The same capability as `wallet.createOffer`: both make an offer from the wallet's coins,
    // and each one is approved on its own, with what it locks up on the approval.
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
        ctx: BridgeContext<'_>,
        tools: BridgeTools<'_>,
        request: &RustBridgeRequest,
    ) -> BridgeApprovalRequestResult {
        let params: WalletCreatePartialOfferParams = parse_required_params(self, request)?;
        let offer = validate_params(&params, now_seconds())?;

        let sage = tools.app_state.read().await;
        super::require_scoped_fingerprint(&ctx, crate::active_wallet_fingerprint(&sage))
            .map_err(|_| BridgeMethodHandleError::wallet_changed())?;
        let summary = offer.approval_summary(&sage).await?;
        Ok(Some(RustBridgeApprovalRequest {
            body: RustBridgeApprovalBody::CreatePartialOffer {
                summary: Box::new(summary),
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

        let RustBridgeApprovalBody::CreatePartialOffer { summary } = &approval.body else {
            return Err(BridgeMethodHandleError::invalid_request(format!(
                "{} approval does not match the request",
                self.name()
            )));
        };

        let params: WalletCreatePartialOfferParams = parse_required_params(self, request)?;
        // Approving can take long enough for the offer to expire.
        let offer = validate_params(&params, now_seconds())?;

        let sage = tools.lock_wallet().await?;

        Ok(Box::new(offer.make_approved(&sage, summary).await?))
    }

    async fn handle(
        &self,
        _ctx: BridgeContext<'_>,
        _tools: BridgeTools<'_>,
        _request: &RustBridgeRequest,
    ) -> BridgeHandleResult {
        // Every partial offer is approved, so this can't be reached. Making one here would lock
        // coins on chain without asking.
        Err(BridgeMethodHandleError::invalid_request(format!(
            "{} requires approval",
            self.name()
        )))
    }
}

#[cfg(test)]
mod tests {
    use futures::FutureExt;
    use rustls::crypto::aws_lc_rs::default_provider;
    use sage_api::{ImportWallet, SetNetwork};
    use serde_json::{Value, json};
    use tempfile::TempDir;

    use super::*;

    const NOW: u64 = 1_800_000_000;
    const CAT_ID: &str = "a628c1c2c6fcb74d53746157e438e108eab5c0bb3e5c80ff9b1910b3e4832913";

    fn request(changes: Value) -> Value {
        let mut value = json!({
            "offerAsset": { "assetId": "", "amount": "1000000000000" },
            "requestAsset": { "assetId": CAT_ID, "amount": 820 },
        });
        let Value::Object(changes) = changes else {
            panic!("changes should be an object");
        };
        for (key, change) in changes {
            value[key] = change;
        }
        value
    }

    fn validate(changes: Value) -> Result<ValidatedPartialOffer, BridgeMethodHandleError> {
        let params = serde_json::from_value(request(changes)).expect("params should decode");
        validate_params(&params, NOW)
    }

    #[tokio::test]
    async fn pending_partial_offer_cannot_sign_on_another_network() {
        let _ = default_provider().install_default();
        let dir = TempDir::new().unwrap();
        let mut sage = Sage::new(dir.path(), true);
        let _events = sage.initialize().await.unwrap();
        sage.set_network(SetNetwork {
            name: "testnet11".into(),
        })
        .await
        .unwrap();
        let account = |key| ImportWallet {
            name: "Test".into(),
            key,
            derivation_index: 0,
            hardened: None,
            unhardened: None,
            save_secrets: true,
            login: true,
            emoji: None,
        };
        sage.import_wallet(account(format!("{}about", "abandon ".repeat(11))))
            .await
            .unwrap();

        let offer = validate(json!({})).unwrap();
        let approval = offer.approval_summary(&sage).await.unwrap();
        assert!(
            serde_json::to_value(&approval)
                .unwrap()
                .get("wallet")
                .is_none()
        );
        assert_eq!(approval.fee_ticker, sage.network().ticker);
        // A failed switch can leave the configuration and wallet out of sync.
        sage.config.network.default_network = "mainnet".into();
        assert_eq!(
            offer.approval_summary(&sage).await.unwrap_err().code,
            "wallet_changed"
        );
        assert_eq!(
            offer
                .make_approved(&sage, &approval)
                .await
                .unwrap_err()
                .code,
            "wallet_changed"
        );
        sage.set_network(SetNetwork {
            name: "mainnet".into(),
        })
        .await
        .unwrap();
        let wallet = sage.wallet().unwrap();
        assert_eq!(wallet.fingerprint, approval.wallet.fingerprint);
        assert_ne!(
            wallet.genesis_challenge.to_bytes(),
            approval.wallet.genesis_challenge
        );

        // A fresh approval reaches the spend lock. The stale one must fail
        // immediately, before selecting coins or signing on mainnet.
        let fresh = offer.approval_summary(&sage).await.unwrap();
        let spends = wallet.lock_spends().await;
        assert!(offer.make_approved(&sage, &fresh).now_or_never().is_none());
        let error = offer
            .make_approved(&sage, &approval)
            .now_or_never()
            .expect("stale approval reached the spend lock")
            .unwrap_err();
        assert_eq!(error.code, "wallet_changed");
        let mut blocked = fresh.clone();
        blocked.requested_revocation_address = Some("revocable".into());
        assert_eq!(
            offer
                .make_approved(&sage, &blocked)
                .now_or_never()
                .unwrap()
                .unwrap_err()
                .code,
            "invalid_request"
        );
        drop(spends);

        sage.import_wallet(account(format!("{}wrong", "zoo ".repeat(11))))
            .await
            .unwrap();
        let other = sage.wallet().unwrap();
        assert_ne!(other.fingerprint, fresh.wallet.fingerprint);
        assert_eq!(other.genesis_challenge, wallet.genesis_challenge);
        let _guard = other.lock_spends().await;
        assert_eq!(
            offer
                .make_approved(&sage, &fresh)
                .now_or_never()
                .unwrap()
                .unwrap_err()
                .code,
            "wallet_changed"
        );
    }

    fn error_message(changes: Value) -> String {
        match validate(changes) {
            Ok(_) => panic!("params should be rejected"),
            Err(error) => error.message,
        }
    }

    #[test]
    fn create_partial_offer_maps_to_make_partial_offer() {
        let offer = validate(json!({
            "minRequestAmount": "9",
            "requiredFee": 5,
            "fee": "1000",
            "expiresAtSecond": NOW + 3600,
        }))
        .expect("params should be valid");
        let request = offer.to_request();

        assert_eq!(request.offered_asset.asset_id, None);
        assert_eq!(
            request.offered_asset.amount.to_u64(),
            Some(1_000_000_000_000)
        );
        assert_eq!(request.requested_asset.asset_id.as_deref(), Some(CAT_ID));
        assert_eq!(request.requested_asset.amount.to_u64(), Some(820));
        assert_eq!(
            request.min_requested_amount.and_then(|min| min.to_u64()),
            Some(9)
        );
        assert_eq!(request.required_fee.and_then(|fee| fee.to_u64()), Some(5));
        assert_eq!(request.fee.to_u64(), Some(1000));
        assert_eq!(request.expires_at_second, Some(NOW + 3600));
        // Nothing the approval doesn't show.
        assert!(request.fee_per_cost.is_none());
        assert!(request.coin_ids.is_none());
        assert!(request.offered_asset.hidden_puzzle_hash.is_none());
        assert!(request.requested_asset.hidden_puzzle_hash.is_none());
    }

    #[test]
    fn omitted_terms_stay_off_the_request() {
        let request = validate(json!({ "requiredFee": 0 }))
            .expect("params should be valid")
            .to_request();

        assert!(request.min_requested_amount.is_none());
        assert!(request.required_fee.is_none());
        assert!(request.expires_at_second.is_none());
        assert_eq!(request.fee.to_u64(), Some(0));
    }

    #[test]
    fn only_two_different_fungible_assets_are_accepted() {
        assert!(
            error_message(json!({ "offerAsset": { "assetId": CAT_ID, "amount": 1 } }))
                .contains("different assets")
        );
        // The same CAT in another case is still the same CAT.
        assert!(
            error_message(
                json!({ "offerAsset": { "assetId": CAT_ID.to_uppercase(), "amount": 1 } })
            )
            .contains("different assets")
        );
        assert!(
            error_message(json!({ "requestAsset": { "assetId": "nft1abc", "amount": 1 } }))
                .contains("must be XCH or a CAT")
        );
        assert!(
            error_message(json!({ "offerAsset": { "assetId": "option1abc", "amount": 1 } }))
                .contains("must be XCH or a CAT")
        );
        assert!(
            error_message(json!({ "requestAsset": { "assetId": "0".repeat(64), "amount": 1 } }))
                .contains("zero asset id")
        );
    }

    #[test]
    fn amounts_out_of_range_are_rejected() {
        assert!(
            error_message(json!({ "offerAsset": { "amount": 0 } })).contains("greater than zero")
        );
        assert!(error_message(json!({ "minRequestAmount": 0 })).contains("minRequestAmount"));
        assert!(error_message(json!({ "minRequestAmount": 821 })).contains("minRequestAmount"));
        assert!(validate(json!({ "minRequestAmount": 820 })).is_ok());
        assert!(error_message(json!({ "fee": "0.1" })).contains("integer number of mojos"));
    }

    #[test]
    fn expiry_must_be_a_date_in_the_future() {
        assert!(error_message(json!({ "expiresAtSecond": NOW })).contains("in the past"));
        assert!(error_message(json!({ "expiresAtSecond": u64::MAX })).contains("9999"));
    }

    #[test]
    fn a_hidden_puzzle_hash_from_the_app_is_refused() {
        assert!(
            error_message(json!({
                "requestAsset": {
                    "assetId": CAT_ID,
                    "amount": 1,
                    "hiddenPuzzleHash": "11".repeat(32),
                },
            }))
            .contains("hiddenPuzzleHash is not supported")
        );
    }

    #[test]
    fn unknown_params_are_rejected() {
        let value = request(json!({ "expiresAt": NOW + 1 }));
        assert!(serde_json::from_value::<WalletCreatePartialOfferParams>(value).is_err());
    }

    #[test]
    fn smallest_fill_must_release_at_least_one_mojo() {
        for (offered, requested, minimum, expected) in [
            (3, 10, None, 4),
            (3, 10, Some(2_u64), 4),
            (3, 10, Some(5), 5),
            (5, 10, None, 2),
            (10, 3, None, 1),
            (2, u64::MAX, None, 1_u64 << 63),
        ] {
            let offer = validate(json!({
                "offerAsset": { "amount": offered },
                "requestAsset": { "assetId": CAT_ID, "amount": requested.to_string() },
                "minRequestAmount": minimum,
            }))
            .unwrap();
            assert_eq!(offer.smallest_fill(), expected);
            assert_eq!(
                offer
                    .to_request()
                    .min_requested_amount
                    .and_then(|amount| amount.to_u64()),
                minimum,
            );
        }
    }

    #[test]
    fn it_is_approved_for_one_wallet_and_shares_the_offer_capability() {
        assert!(WalletCreatePartialOffer.requires_signing());
        assert!(WalletCreatePartialOffer.binds_approval_to_wallet());
        assert_eq!(
            format!("{:?}", WalletCreatePartialOffer.capability()),
            format!(
                "{:?}",
                BridgeMethodCapability::user(UserBridgeCapability::WalletCreateOffer)
            )
        );
    }
}
