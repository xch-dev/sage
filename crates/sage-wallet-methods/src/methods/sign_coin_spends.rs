use async_trait::async_trait;
use sage_api::{
    Amount, Asset, AssetKind, CoinJson, CoinSpendJson, SignCoinSpends, SignCoinSpendsResponse,
    TransactionInput, TransactionOutput, TransactionSummary, ViewCoinSpends,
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
    pub receiving: bool,
    pub burning: bool,
}

impl From<TransactionOutput> for WalletSignCoinSpendsApprovalOutput {
    fn from(output: TransactionOutput) -> Self {
        Self {
            coin_id: output.coin_id,
            amount: output.amount.into(),
            address: output.address,
            receiving: output.receiving,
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

/// What the transaction does to the wallet's balance of one asset.
#[derive(Debug, Clone, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct WalletSignCoinSpendsApprovalChange {
    pub asset: WalletSignCoinSpendsApprovalAsset,
    /// The difference, without a sign.
    pub amount: String,
    pub leaving: bool,
}

#[derive(Debug, Clone, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct WalletSignCoinSpendsApprovalSummary {
    /// Every asset the wallet ends up with more or less of. A fee paid by the wallet is included.
    pub changes: Vec<WalletSignCoinSpendsApprovalChange>,
    /// The fee the transaction actually pays, including any that isn't declared.
    pub fee: WalletSignCoinSpendsAmount,
    /// The sum of the transaction's `RESERVE_FEE` conditions.
    pub declared_fee: WalletSignCoinSpendsAmount,
    pub inputs: Vec<WalletSignCoinSpendsApprovalInput>,
}

impl WalletSignCoinSpendsApprovalSummary {
    /// `own` says which inputs are the wallet's.
    fn new(summary: TransactionSummary, own: &[bool]) -> Self {
        Self {
            changes: balance_changes(&summary.inputs, own),
            fee: summary.fee.into(),
            declared_fee: summary.declared_fee.into(),
            inputs: summary.inputs.into_iter().map(Into::into).collect(),
        }
    }
}

/// Adds up what the wallet's coins hold and what it gets back. Coins of no known asset aren't the
/// wallet's, so they're left out.
fn balance_changes(
    inputs: &[TransactionInput],
    own: &[bool],
) -> Vec<WalletSignCoinSpendsApprovalChange> {
    let mut changes: Vec<(&Asset, i128)> = Vec::new();
    for (input, own) in inputs.iter().zip(own) {
        let Some(asset) = &input.asset else { continue };
        let value = |amount: &Amount| i128::from(amount.to_u64().unwrap_or_default());
        let spent = if *own { value(&input.amount) } else { 0 };
        let received = input.outputs.iter().filter(|output| output.receiving);
        let change = received.map(|output| value(&output.amount)).sum::<i128>() - spent;

        match changes
            .iter_mut()
            .find(|(a, _)| a.asset_id == asset.asset_id)
        {
            Some((_, total)) => *total += change,
            None => changes.push((asset, change)),
        }
    }
    changes
        .into_iter()
        .filter(|(_, change)| *change != 0)
        .map(|(asset, change)| WalletSignCoinSpendsApprovalChange {
            asset: asset.clone().into(),
            amount: change.unsigned_abs().to_string(),
            leaving: change < 0,
        })
        .collect()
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
    let summary = gate
        .lookups()
        .view_coin_spends(ViewCoinSpends {
            coin_spends: request.coin_spends.clone(),
        })
        .await
        .map_err(|err| {
            MethodError::invalid_request(format!("failed to preview coin spends: {err}"))
        })?
        .summary;
    let addresses: Vec<String> = summary.inputs.iter().map(|i| i.address.clone()).collect();
    let own = gate
        .lookups()
        .own_addresses(&addresses)
        .await
        .map_err(|err| MethodError::internal_error(err.to_string()))?;

    Ok(WalletApprovalBody::SignCoinSpends {
        summary: WalletSignCoinSpendsApprovalSummary::new(summary, &own),
        ticker: xch_ticker(gate).await,
        partial_sign: request.partial,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn asset(asset_id: Option<&str>, ticker: &str) -> Asset {
        Asset {
            asset_id: asset_id.map(ToString::to_string),
            name: None,
            ticker: Some(ticker.to_string()),
            precision: 3,
            icon_url: None,
            description: None,
            is_sensitive_content: false,
            is_visible: true,
            revocation_address: None,
            kind: AssetKind::Token,
        }
    }

    /// An input of `amount`, with outputs as amount and whether the wallet receives it.
    fn input(asset: Option<Asset>, amount: u64, outputs: &[(u64, bool)]) -> TransactionInput {
        let output = |&(amount, receiving): &(u64, bool)| TransactionOutput {
            coin_id: String::new(),
            amount: Amount::u64(amount),
            address: String::new(),
            receiving,
            burning: false,
        };
        TransactionInput {
            coin_id: String::new(),
            amount: Amount::u64(amount),
            address: String::new(),
            asset,
            outputs: outputs.iter().map(output).collect(),
        }
    }

    #[test]
    fn changes_are_what_the_wallet_gains_and_loses() {
        let xch = || Some(asset(None, "XCH"));
        let cat = || Some(asset(Some("aa"), "xch"));
        let inputs = [
            // Two coins of the wallet's, with change and a fee of 5.
            input(xch(), 1000, &[(600, false), (300, true)]),
            input(xch(), 100, &[(95, true)]),
            // Someone else pays the wallet a CAT and keeps the change.
            input(cat(), 50, &[(20, true), (30, false)]),
            // A coin of another kind that isn't the wallet's.
            input(None, u64::MAX, &[(u64::MAX, false)]),
        ];
        let changes = balance_changes(&inputs, &[true, true, false, false]);
        let changes: Vec<_> = changes
            .iter()
            .map(|change| {
                let fake = change.asset.impersonates_xch;
                (change.amount.as_str(), change.leaving, fake)
            })
            .collect();
        assert_eq!(changes, [("705", true, false), ("20", false, true)]);
    }

    #[test]
    fn moving_coins_within_the_wallet_changes_nothing() {
        let inputs = [input(Some(asset(None, "XCH")), 10, &[(10, true)])];
        assert!(balance_changes(&inputs, &[true]).is_empty());
    }
}
