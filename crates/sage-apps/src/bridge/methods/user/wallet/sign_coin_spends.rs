use async_trait::async_trait;
use sage_api::{
    Amount, Asset, AssetKind, CoinJson, CoinSpendJson, OutputClawback, OutputPurpose,
    SignCoinSpends, SignCoinSpendsResponse, TransactionInput, TransactionOutput,
    TransactionSummary, UnaccountedAsset, UnidentifiedCoin, ViewCoinSpends,
};
use serde::{Deserialize, Serialize};
use specta::Type;

use crate::{
    BridgeApprovalRequestResult, BridgeContext, BridgeHandleResult, BridgeMethod,
    BridgeMethodCapability, BridgeMethodHandleError, BridgeTools, RustBridgeApprovalBody,
    RustBridgeApprovalRequest, RustBridgeRequest, UserBridgeCapability, parse_required_params,
};

#[derive(Debug, Clone, Copy)]
pub struct WalletSignCoinSpends;

#[derive(Debug, Clone, Deserialize, Serialize, Type)]
#[serde(untagged)]
pub enum WalletSignCoinSpendsAmount {
    String(String),
    Number(u64),
}

impl From<WalletSignCoinSpendsAmount> for Amount {
    fn from(amount: WalletSignCoinSpendsAmount) -> Self {
        match amount {
            WalletSignCoinSpendsAmount::String(value) => Self::String(value),
            WalletSignCoinSpendsAmount::Number(value) => Self::Number(value),
        }
    }
}

impl From<Amount> for WalletSignCoinSpendsAmount {
    fn from(amount: Amount) -> Self {
        match amount {
            Amount::String(value) => Self::String(value),
            Amount::Number(value) => Self::Number(value),
        }
    }
}

#[derive(Debug, Clone, Deserialize, Type)]
#[serde(deny_unknown_fields)]
pub struct WalletSignCoinSpendsCoin {
    pub parent_coin_info: String,
    pub puzzle_hash: String,
    pub amount: WalletSignCoinSpendsAmount,
}

impl From<WalletSignCoinSpendsCoin> for CoinJson {
    fn from(coin: WalletSignCoinSpendsCoin) -> Self {
        Self {
            parent_coin_info: coin.parent_coin_info,
            puzzle_hash: coin.puzzle_hash,
            amount: coin.amount.into(),
        }
    }
}

#[derive(Debug, Clone, Deserialize, Type)]
#[serde(deny_unknown_fields)]
pub struct WalletSignCoinSpend {
    pub coin: WalletSignCoinSpendsCoin,
    pub puzzle_reveal: String,
    pub solution: String,
}

impl From<WalletSignCoinSpend> for CoinSpendJson {
    fn from(spend: WalletSignCoinSpend) -> Self {
        Self {
            coin: spend.coin.into(),
            puzzle_reveal: spend.puzzle_reveal,
            solution: spend.solution,
        }
    }
}

#[derive(Debug, Clone, Deserialize, Type)]
#[serde(deny_unknown_fields)]
#[serde(rename_all = "camelCase")]
pub struct WalletSignCoinSpendsParams {
    pub coin_spends: Vec<WalletSignCoinSpend>,
    #[serde(default)]
    pub partial_sign: Option<bool>,
}

impl WalletSignCoinSpendsParams {
    fn into_request(self) -> SignCoinSpends {
        SignCoinSpends {
            coin_spends: self.coin_spends.into_iter().map(Into::into).collect(),
            auto_submit: false,
            partial: self.partial_sign.unwrap_or(false),
            aggregated_signature: None,
        }
    }

    fn preview_request(&self) -> ViewCoinSpends {
        ViewCoinSpends {
            coin_spends: self
                .coin_spends
                .clone()
                .into_iter()
                .map(Into::into)
                .collect(),
            for_signing: true,
        }
    }
}

#[derive(Debug, Clone, Serialize, Type)]
#[serde(transparent)]
pub struct WalletSignCoinSpendsResult(pub String);

impl From<SignCoinSpendsResponse> for WalletSignCoinSpendsResult {
    fn from(response: SignCoinSpendsResponse) -> Self {
        Self(response.spend_bundle.aggregated_signature)
    }
}

#[derive(Debug, Clone, Copy, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum WalletSignCoinSpendsApprovalAssetKind {
    Token,
    Nft,
    Did,
    Option,
}

impl From<AssetKind> for WalletSignCoinSpendsApprovalAssetKind {
    fn from(kind: AssetKind) -> Self {
        match kind {
            AssetKind::Token => Self::Token,
            AssetKind::Nft => Self::Nft,
            AssetKind::Did => Self::Did,
            AssetKind::Option => Self::Option,
        }
    }
}

#[derive(Debug, Clone, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct WalletSignCoinSpendsApprovalAsset {
    pub asset_id: Option<String>,
    pub name: Option<String>,
    pub ticker: Option<String>,
    pub precision: u8,
    pub kind: WalletSignCoinSpendsApprovalAssetKind,
    /// Whether it's a CAT that its issuer can take back.
    pub is_revocable: bool,
}

impl From<Asset> for WalletSignCoinSpendsApprovalAsset {
    fn from(asset: Asset) -> Self {
        Self {
            asset_id: asset.asset_id,
            name: asset.name,
            ticker: asset.ticker,
            precision: asset.precision,
            kind: asset.kind.into(),
            is_revocable: asset.revocation_address.is_some(),
        }
    }
}

/// A coin that its sender can take back until it's claimed.
#[derive(Debug, Clone, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct WalletSignCoinSpendsApprovalClawback {
    pub sender_address: String,
    pub receiver_address: String,
}

impl From<OutputClawback> for WalletSignCoinSpendsApprovalClawback {
    fn from(clawback: OutputClawback) -> Self {
        Self {
            sender_address: clawback.sender_address,
            receiver_address: clawback.receiver_address,
        }
    }
}

#[derive(Debug, Clone, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct WalletSignCoinSpendsApprovalOutput {
    pub coin_id: String,
    pub amount: WalletSignCoinSpendsAmount,
    pub address: String,
    pub receiving: bool,
    pub burning: bool,
    /// What the coin is for, if it isn't simply sent to the address.
    pub purpose: Option<OutputPurpose>,
    /// Who can still take the coin back, if it's somebody other than this wallet.
    pub clawback: Option<WalletSignCoinSpendsApprovalClawback>,
    /// Whether it's a profile that others are able to recover.
    pub is_recoverable: bool,
}

impl From<TransactionOutput> for WalletSignCoinSpendsApprovalOutput {
    fn from(output: TransactionOutput) -> Self {
        Self {
            coin_id: output.coin_id,
            amount: output.amount.into(),
            address: output.address,
            receiving: output.receiving,
            burning: output.burning,
            purpose: output.purpose,
            clawback: output.clawback.map(Into::into),
            is_recoverable: output.is_recoverable,
        }
    }
}

#[derive(Debug, Clone, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct WalletSignCoinSpendsApprovalInput {
    pub coin_id: String,
    pub amount: WalletSignCoinSpendsAmount,
    pub address: String,
    pub asset: Option<WalletSignCoinSpendsApprovalAsset>,
    pub outputs: Vec<WalletSignCoinSpendsApprovalOutput>,
}

impl From<TransactionInput> for WalletSignCoinSpendsApprovalInput {
    fn from(input: TransactionInput) -> Self {
        Self {
            coin_id: input.coin_id,
            amount: input.amount.into(),
            address: input.address,
            asset: input.asset.map(Into::into),
            outputs: input.outputs.into_iter().map(Into::into).collect(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct WalletSignCoinSpendsApprovalUnaccounted {
    pub asset: Option<WalletSignCoinSpendsApprovalAsset>,
    pub amount: WalletSignCoinSpendsAmount,
}

impl From<UnaccountedAsset> for WalletSignCoinSpendsApprovalUnaccounted {
    fn from(unaccounted: UnaccountedAsset) -> Self {
        Self {
            asset: unaccounted.asset.map(Into::into),
            amount: unaccounted.amount.into(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct WalletSignCoinSpendsApprovalUnidentified {
    pub coin_id: String,
    pub amount: WalletSignCoinSpendsAmount,
}

impl From<UnidentifiedCoin> for WalletSignCoinSpendsApprovalUnidentified {
    fn from(coin: UnidentifiedCoin) -> Self {
        Self {
            coin_id: coin.coin_id,
            amount: coin.amount.into(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct WalletSignCoinSpendsApprovalSummary {
    /// The fee the transaction actually pays, including any that isn't declared.
    pub fee: WalletSignCoinSpendsAmount,
    /// The sum of the transaction's `RESERVE_FEE` conditions.
    pub declared_fee: WalletSignCoinSpendsAmount,
    pub inputs: Vec<WalletSignCoinSpendsApprovalInput>,
    /// The spends that seem to pay this wallet, although its signature doesn't insist on it.
    pub unguaranteed_payments: Vec<WalletSignCoinSpendsApprovalInput>,
    /// What this wallet would sign away without it being certain where that goes.
    pub unaccounted: Vec<WalletSignCoinSpendsApprovalUnaccounted>,
    /// The coins that could be worth more than the XCH in them, since Sage can't identify them.
    pub unidentified: Vec<WalletSignCoinSpendsApprovalUnidentified>,
}

impl From<TransactionSummary> for WalletSignCoinSpendsApprovalSummary {
    fn from(summary: TransactionSummary) -> Self {
        Self {
            fee: summary.fee.into(),
            declared_fee: summary.declared_fee.into(),
            inputs: summary.inputs.into_iter().map(Into::into).collect(),
            unguaranteed_payments: summary
                .unguaranteed_payments
                .into_iter()
                .map(Into::into)
                .collect(),
            unaccounted: summary.unaccounted.into_iter().map(Into::into).collect(),
            unidentified: summary.unidentified.into_iter().map(Into::into).collect(),
        }
    }
}

fn validate_params(params: &WalletSignCoinSpendsParams) -> Result<(), BridgeMethodHandleError> {
    if params.coin_spends.is_empty() {
        return Err(BridgeMethodHandleError::invalid_request(
            "coinSpends must contain at least one coin spend",
        ));
    }

    Ok(())
}

#[async_trait]
impl BridgeMethod for WalletSignCoinSpends {
    fn name(&self) -> &'static str {
        "wallet.signCoinSpends"
    }

    fn capability(&self) -> BridgeMethodCapability {
        BridgeMethodCapability::user(UserBridgeCapability::WalletSignCoinSpends)
    }

    fn binds_approval_to_wallet(&self) -> bool {
        true
    }

    fn requires_signing(&self) -> bool {
        true
    }

    async fn prepare_approval(
        &self,
        _ctx: BridgeContext<'_>,
        tools: BridgeTools<'_>,
        request: &RustBridgeRequest,
    ) -> BridgeApprovalRequestResult {
        let params: WalletSignCoinSpendsParams = parse_required_params(self, request)?;
        validate_params(&params)?;

        let summary = tools
            .app_state
            .read()
            .await
            .view_coin_spends(params.preview_request())
            .await
            .map_err(|err| {
                BridgeMethodHandleError::invalid_request(format!(
                    "failed to preview coin spends: {err}"
                ))
            })?
            .summary
            .into();

        Ok(Some(RustBridgeApprovalRequest {
            body: RustBridgeApprovalBody::SignCoinSpends {
                summary,
                partial_sign: params.partial_sign.unwrap_or(false),
            },
        }))
    }

    async fn handle(
        &self,
        _ctx: BridgeContext<'_>,
        tools: BridgeTools<'_>,
        request: &RustBridgeRequest,
    ) -> BridgeHandleResult {
        let params: WalletSignCoinSpendsParams = parse_required_params(self, request)?;
        validate_params(&params)?;

        let response = tools
            .lock_wallet()
            .await?
            .sign_coin_spends(params.into_request())
            .await
            .map_err(|err| {
                BridgeMethodHandleError::internal_error(format!("{} failed: {err}", self.name()))
            })?;

        Ok(Box::new(WalletSignCoinSpendsResult::from(response)))
    }
}
