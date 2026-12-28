use std::collections::HashSet;

use async_trait::async_trait;
use sage::SpendPreview;
use sage_api::{
    Amount, Asset, AssetKind, CoinJson, CoinSpendJson, SignCoinSpends, SignCoinSpendsResponse,
    TransactionInput, TransactionOutput, ViewCoinSpends,
};
use serde::{Deserialize, Serialize};
use specta::Type;
use utoipa::ToSchema;

use crate::{
    CallError, MethodError, MethodParams, WalletApprovalBody, WalletCall, WalletCallMethod,
    WalletMethod, is_xch_label, xch_ticker,
};
use sage_auth::Gate;

#[derive(Debug, Clone, Copy)]
pub struct WalletSignCoinSpends;

#[derive(Debug, Clone, Deserialize, Serialize, Type, ToSchema)]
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

#[derive(Debug, Clone, Deserialize, Type, ToSchema)]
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

#[derive(Debug, Clone, Deserialize, Type, ToSchema)]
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

#[derive(Debug, Clone, Deserialize, Type, ToSchema)]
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
    /// Whether it isn't XCH but its name or ticker reads as if it were.
    pub impersonates_xch: bool,
}

impl From<Asset> for WalletSignCoinSpendsApprovalAsset {
    fn from(asset: Asset) -> Self {
        let impersonates_xch = asset.asset_id.is_some()
            && (is_xch_label(asset.name.as_deref()) || is_xch_label(asset.ticker.as_deref()));
        Self {
            impersonates_xch,
            asset_id: asset.asset_id,
            name: asset.name,
            ticker: asset.ticker,
            precision: asset.precision,
            kind: asset.kind.into(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct WalletSignCoinSpendsApprovalOutput {
    pub coin_id: String,
    pub amount: WalletSignCoinSpendsAmount,
    pub address: String,
    /// Whether only the wallet can spend it.
    pub receiving: bool,
    /// Whether it's meant for the wallet, but someone else may be able to take it back.
    pub reversible: bool,
    pub burning: bool,
}

impl WalletSignCoinSpendsApprovalOutput {
    fn new(output: TransactionOutput, kept: &HashSet<String>) -> Self {
        let receiving = kept.contains(&output.coin_id);
        Self {
            coin_id: output.coin_id,
            amount: output.amount.into(),
            address: output.address,
            receiving,
            reversible: output.receiving && !receiving,
            burning: output.burning,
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

impl WalletSignCoinSpendsApprovalInput {
    fn new(input: TransactionInput, kept: &HashSet<String>) -> Self {
        let outputs = input.outputs.into_iter();
        Self {
            coin_id: input.coin_id,
            amount: input.amount.into(),
            address: input.address,
            asset: input.asset.map(Into::into),
            outputs: outputs
                .map(|output| WalletSignCoinSpendsApprovalOutput::new(output, kept))
                .collect(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct WalletSignCoinSpendsApprovalAmount {
    pub asset: WalletSignCoinSpendsApprovalAsset,
    pub amount: String,
}

fn amounts(amounts: Vec<(Asset, u128)>) -> Vec<WalletSignCoinSpendsApprovalAmount> {
    let amounts = amounts.into_iter();
    amounts
        .map(|(asset, amount)| WalletSignCoinSpendsApprovalAmount {
            asset: asset.into(),
            amount: amount.to_string(),
        })
        .collect()
}

#[derive(Debug, Clone, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct WalletSignCoinSpendsApprovalSummary {
    /// What the wallet gives up, including any fee it pays.
    pub sending: Vec<WalletSignCoinSpendsApprovalAmount>,
    /// What coins that aren't the wallet's pay it, which may not happen.
    pub receiving: Vec<WalletSignCoinSpendsApprovalAmount>,
    /// Whether it spends coins that don't look like the wallet's, which `sending` leaves out.
    pub has_other_coins: bool,
    /// The fee the transaction actually pays, including any that isn't declared.
    pub fee: WalletSignCoinSpendsAmount,
    /// The sum of the transaction's `RESERVE_FEE` conditions.
    pub declared_fee: WalletSignCoinSpendsAmount,
    pub inputs: Vec<WalletSignCoinSpendsApprovalInput>,
}

impl From<SpendPreview> for WalletSignCoinSpendsApprovalSummary {
    fn from(SpendPreview { summary, effect }: SpendPreview) -> Self {
        let inputs = summary.inputs.into_iter();
        Self {
            sending: amounts(effect.sending),
            receiving: amounts(effect.receiving),
            has_other_coins: effect.has_other_coins,
            fee: summary.fee.into(),
            declared_fee: summary.declared_fee.into(),
            inputs: inputs
                .map(|input| WalletSignCoinSpendsApprovalInput::new(input, &effect.kept))
                .collect(),
        }
    }
}

fn validate_params(params: &WalletSignCoinSpendsParams) -> Result<(), MethodError> {
    if params.coin_spends.is_empty() {
        return Err(MethodError::invalid_request(
            "coinSpends must contain at least one coin spend",
        ));
    }

    Ok(())
}

#[async_trait]
impl WalletMethod for WalletSignCoinSpends {
    fn name(&self) -> &'static str {
        "wallet.signCoinSpends"
    }

    fn operation(&self) -> &'static str {
        "sign_coin_spends"
    }

    fn call_method(&self) -> Option<&dyn WalletCallMethod> {
        Some(self)
    }
}

#[async_trait]
impl WalletCallMethod for WalletSignCoinSpends {
    async fn call(&self, _gate: &Gate, params: MethodParams<'_>) -> Result<WalletCall, CallError> {
        let params: WalletSignCoinSpendsParams = params.required(self.name())?;
        validate_params(&params)?;
        Ok(WalletCall::SignCoinSpends(params.into_request()))
    }
}

/// Previews the coin spends that will be signed.
pub(crate) async fn sign_coin_spends_approval(
    gate: &Gate,
    request: &SignCoinSpends,
) -> Result<WalletApprovalBody, MethodError> {
    let preview = gate
        .lookups()
        .preview_coin_spends(ViewCoinSpends {
            coin_spends: request.coin_spends.clone(),
        })
        .await
        .map_err(|err| {
            MethodError::invalid_request(format!("failed to preview coin spends: {err}"))
        })?;

    Ok(WalletApprovalBody::SignCoinSpends {
        summary: preview.into(),
        ticker: xch_ticker(gate).await,
        partial_sign: request.partial,
    })
}
