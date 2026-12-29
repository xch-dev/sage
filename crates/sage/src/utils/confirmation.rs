use std::{collections::HashMap, mem};

use chia_wallet_sdk::{driver::BURN_PUZZLE_HASH, prelude::*, puzzles::SETTLEMENT_PAYMENT_HASH};
use sage_api::{
    Amount, CoinJson, CoinSpendJson, HandleRecord, OutputClawback, OutputPurpose, SpendBundleJson,
    TransactionInput, TransactionOutput, TransactionSummary, UnaccountedAsset, UnidentifiedCoin,
};
use sage_assets::{Data, base64_data_uri};
use sage_database::{Asset, AssetKind, Database, ParsedNftMetadata};
use sage_wallet::{CoinKind, RequestedTransaction, Transaction, Unaccounted, compute_nft_info};

use crate::{Error, HandleSend, Result, Sage};

use super::{parse_coin_id, parse_hash, parse_program, parse_signature};

#[derive(Debug, Default)]
pub struct ConfirmationInfo {
    pub nft_data: HashMap<Bytes32, Data>,
    pub uri_hashes: HashMap<Vec<String>, Bytes32>,
    /// The verified handle recipients, shown in the summary.
    pub handles: Vec<HandleRecord>,
    /// The handle recipients to check again before the transaction is submitted, and to
    /// record once it is.
    pub handle_sends: Vec<HandleSend>,
}

impl Sage {
    pub(crate) async fn summarize(
        &self,
        coin_spends: Vec<CoinSpend>,
        mut cache: ConfirmationInfo,
    ) -> Result<TransactionSummary> {
        let cost = self.cost_rules().await?.cost(&coin_spends);
        let transaction = Transaction::from_coin_spends(coin_spends)?;

        self.summarize_transaction(transaction, cost, &mut cache, false)
            .await
    }

    /// Summarizes a transaction that Sage didn't make, with only what's certain to happen if the
    /// wallet signs it. Other payments to the wallet are listed separately.
    pub(crate) async fn summarize_request(
        &self,
        coin_spends: Vec<CoinSpend>,
    ) -> Result<TransactionSummary> {
        let wallet = self.wallet()?;
        let cost = self.cost_rules().await?.cost(&coin_spends);

        let RequestedTransaction {
            certain,
            unguaranteed,
            unaccounted,
            exercised,
            unidentified,
        } = if wallet.kind.launcher_id().is_some() {
            wallet.requested_vault_transaction(coin_spends).await?
        } else {
            let master_pk = self.keychain.extract_public_key(wallet.fingerprint)?;
            let signed = wallet
                .find_signed_coins(&coin_spends, &wallet.agg_sig_constants, master_pk)
                .await?;
            wallet.requested_transaction(coin_spends, &signed).await?
        };

        let mut cache = ConfirmationInfo::default();
        let mut summary = self
            .summarize_transaction(certain, cost, &mut cache, true)
            .await?;
        summary.unguaranteed_payments = self
            .summarize_inputs(unguaranteed, &mut cache, true)
            .await?;

        let mut assets: HashMap<String, Option<sage_api::Asset>> = self
            .summarize_inputs(exercised, &mut cache, true)
            .await?
            .into_iter()
            .chain(summary.inputs.iter().cloned())
            .map(|input| (input.coin_id, input.asset))
            .collect();

        for unaccounted in unaccounted {
            let (asset, amount) = match unaccounted {
                Unaccounted::Xch(amount) => {
                    let asset = wallet.db.asset(Bytes32::default()).await?;
                    (
                        asset.map(|asset| self.encode_asset(asset)).transpose()?,
                        amount,
                    )
                }
                Unaccounted::Asset { coin_id, amount } => {
                    let asset = assets.remove(&hex::encode(coin_id));
                    (asset.flatten(), amount)
                }
            };
            summary.unaccounted.push(UnaccountedAsset {
                asset,
                amount: Amount::u64(amount),
            });
        }

        summary.unidentified = unidentified
            .into_iter()
            .map(|coin| UnidentifiedCoin {
                coin_id: hex::encode(coin.coin_id()),
                amount: Amount::u64(coin.amount),
            })
            .collect();

        Ok(summary)
    }

    async fn summarize_transaction(
        &self,
        transaction: Transaction,
        cost: Option<u64>,
        cache: &mut ConfirmationInfo,
        is_request: bool,
    ) -> Result<TransactionSummary> {
        let declared_fee = transaction.fee;
        // A transaction that leaves less than its declared fee can't be valid on its own, so
        // the rest must come from spends that aren't here, like one that creates more than it
        // spends. Any transaction it's part of pays at least the declared fee.
        let fee = transaction
            .actual_fee
            .filter(|actual_fee| *actual_fee >= declared_fee)
            .unwrap_or(declared_fee);

        Ok(TransactionSummary {
            fee: Amount::u64(fee),
            declared_fee: Amount::u64(declared_fee),
            cost,
            inputs: self
                .summarize_inputs(transaction.inputs, cache, is_request)
                .await?,
            unguaranteed_payments: Vec::new(),
            unaccounted: Vec::new(),
            unidentified: Vec::new(),
            handles: mem::take(&mut cache.handles),
        })
    }

    async fn summarize_inputs(
        &self,
        transaction_inputs: Vec<sage_wallet::TransactionInput>,
        cache: &mut ConfirmationInfo,
        is_request: bool,
    ) -> Result<Vec<TransactionInput>> {
        let wallet = self.wallet()?;
        // Coins which aren't known to be anything else still hold XCH, so they aren't left out.
        let default_asset = if is_request {
            wallet.db.asset(Bytes32::default()).await?
        } else {
            None
        };

        let input_coins: HashMap<Bytes32, Coin> = transaction_inputs
            .iter()
            .map(|input| {
                let coin = input.coin_spend.coin;
                (coin.coin_id(), coin)
            })
            .collect();

        let marker_puzzle_hashes = wallet.vault_marker_puzzle_hashes().await?;
        let is_marker =
            |coin: Coin| coin.amount == 0 && marker_puzzle_hashes.contains(&coin.puzzle_hash);

        let mut inputs = Vec::with_capacity(transaction_inputs.len());

        for input in transaction_inputs {
            let coin = input.coin_spend.coin;

            // The vault itself is spent whenever something of it is. That's only worth showing if
            // it does more than that, which a different vault coin or another output would be.
            let is_vault_coin = wallet.is_vault_coin(coin).await?;

            if is_vault_coin
                && input
                    .outputs
                    .iter()
                    .filter(|output| !is_marker(output.coin))
                    .map(|output| (output.coin.puzzle_hash, output.coin.amount))
                    .eq([(coin.puzzle_hash, coin.amount)])
            {
                continue;
            }

            let mut p2_puzzle_hash = coin.puzzle_hash;
            let mut has_other_revocation_terms = false;

            let unnamed = match &input.kind {
                CoinKind::Launcher | CoinKind::Unknown => None,
                CoinKind::Cat { info } => Some(Asset {
                    hidden_puzzle_hash: info.hidden_puzzle_hash,
                    ..unnamed_asset(info.asset_id, AssetKind::Token)
                }),
                CoinKind::Nft { info, .. } => Some(unnamed_asset(info.launcher_id, AssetKind::Nft)),
                CoinKind::Did { info, .. } => Some(unnamed_asset(info.launcher_id, AssetKind::Did)),
                CoinKind::Option { info, .. } => {
                    Some(unnamed_asset(info.launcher_id, AssetKind::Option))
                }
            };

            let asset = match input.kind {
                CoinKind::Launcher => None,
                CoinKind::Unknown => {
                    if let Some(owner_puzzle_hash) = owner_puzzle_hash(coin, &input_coins)
                        && wallet.db.is_p2_puzzle_hash(owner_puzzle_hash).await?
                    {
                        wallet.db.asset(Bytes32::default()).await?
                    } else {
                        None
                    }
                }
                CoinKind::Cat { info } => {
                    p2_puzzle_hash = info.p2_puzzle_hash;
                    has_other_revocation_terms = self
                        .has_other_revocation_terms(info.asset_id, info.hidden_puzzle_hash, true)
                        .await?;

                    // What the wallet has saved for the CAT can differ from this coin.
                    match self.cache_cat(info.asset_id, info.hidden_puzzle_hash).await {
                        Ok(mut asset) => {
                            asset.hidden_puzzle_hash = info.hidden_puzzle_hash;
                            Some(asset)
                        }
                        Err(Error::MissingCat(_)) => None,
                        Err(err) => return Err(err),
                    }
                }
                CoinKind::Nft { info, .. } => {
                    let mut allocator = Allocator::new();
                    let metadata = info.metadata.to_clvm(&mut allocator)?;
                    p2_puzzle_hash = info.p2_puzzle_hash;
                    Some(
                        self.cache_nft(
                            &allocator,
                            info.launcher_id,
                            metadata,
                            info.metadata_updater_puzzle_hash,
                            cache,
                        )
                        .await?,
                    )
                }
                CoinKind::Did { info, .. } => wallet.db.asset(info.launcher_id).await?,
                // TODO: Is this correct? We should probably validate and fill in option info somehow
                CoinKind::Option { info, .. } => wallet.db.asset(info.launcher_id).await?,
            };

            // The spend chooses its asset ID, so it could name XCH or another kind of asset.
            let asset = match unnamed {
                None => asset.or_else(|| default_asset.clone().filter(|_| !is_vault_coin)),
                Some(unnamed) if unnamed.hash == Bytes32::default() => None,
                Some(unnamed) => Some(
                    asset
                        .filter(|asset| asset.kind == unnamed.kind)
                        .unwrap_or(unnamed),
                ),
            };

            let address = self.encode_address(p2_puzzle_hash)?;

            let mut outputs = Vec::new();

            for output in input.outputs {
                let coin_id = output.coin.coin_id();
                let own_p2_puzzle_hash = output
                    .kind
                    .p2_puzzle_hash()
                    .unwrap_or(output.coin.puzzle_hash);

                // If somebody else can take the coin back, it isn't the receiver's yet.
                let clawback = match output.kind.clawback_puzzle_hashes() {
                    Some((sender, receiver))
                        if !wallet.db.is_custody_p2_puzzle_hash(sender).await? =>
                    {
                        Some(OutputClawback {
                            sender_address: self.encode_address(sender)?,
                            receiver_address: self.encode_address(receiver)?,
                        })
                    }
                    _ => None,
                };

                let p2_puzzle_hash = if output.is_shared {
                    SETTLEMENT_PAYMENT_HASH.into()
                } else if has_other_revocation_terms {
                    // The wallet wouldn't keep it, since it isn't the same as what it has.
                    output.coin.puzzle_hash
                } else if clawback.is_some() {
                    own_p2_puzzle_hash
                } else {
                    output
                        .kind
                        .receiver_custody_p2_puzzle_hash()
                        .unwrap_or(output.coin.puzzle_hash)
                };

                // Anyone can claim it, unless it's already used in this transaction.
                let is_traded = output.is_shared
                    || own_p2_puzzle_hash == SETTLEMENT_PAYMENT_HASH.into()
                        && !input_coins.contains_key(&coin_id);
                let purpose = if is_marker(output.coin) {
                    Some(OutputPurpose::VaultMarker)
                } else {
                    is_traded.then_some(OutputPurpose::Trade)
                };
                let is_recoverable = output.kind.is_recoverable();
                let is_own = wallet.db.is_custody_p2_puzzle_hash(p2_puzzle_hash).await?;

                outputs.push(TransactionOutput {
                    coin_id: hex::encode(coin_id),
                    amount: Amount::u64(output.coin.amount),
                    address: self.encode_address(p2_puzzle_hash)?,
                    // Sage doesn't add anything to a profile, so it only holds more after a request.
                    receiving: is_own && !(is_request && is_recoverable),
                    burning: p2_puzzle_hash == BURN_PUZZLE_HASH,
                    purpose,
                    clawback,
                    is_recoverable,
                });
            }

            inputs.push(TransactionInput {
                coin_id: hex::encode(coin.coin_id()),
                amount: Amount::u64(coin.amount),
                address,
                asset: asset.map(|asset| self.encode_asset(asset)).transpose()?,
                outputs,
            });
        }

        Ok(inputs)
    }

    fn encode_address(&self, puzzle_hash: Bytes32) -> Result<String> {
        Ok(Address::new(puzzle_hash, self.network().prefix()).encode()?)
    }
}

fn unnamed_asset(hash: Bytes32, kind: AssetKind) -> Asset {
    Asset {
        hash,
        name: None,
        ticker: None,
        precision: if kind == AssetKind::Token { 3 } else { 1 },
        icon_url: None,
        description: None,
        is_sensitive_content: false,
        is_visible: true,
        hidden_puzzle_hash: None,
        kind,
    }
}

/// Settlement coins don't have an owner, but ones we created are still our XCH. This is the
/// puzzle hash of the first ancestor in the transaction that isn't a settlement coin.
fn owner_puzzle_hash(coin: Coin, input_coins: &HashMap<Bytes32, Coin>) -> Option<Bytes32> {
    let mut owner = coin;

    while owner.puzzle_hash == SETTLEMENT_PAYMENT_HASH.into() {
        owner = *input_coins.get(&owner.parent_coin_info)?;
    }

    Some(owner.puzzle_hash)
}

#[derive(Debug, Default)]
pub struct ExtractedNftData {
    pub name: Option<String>,
    pub description: Option<String>,
    pub icon_url: Option<String>,
    pub is_sensitive_content: bool,
}

pub async fn extract_nft_data(
    db: Option<&Database>,
    onchain_metadata: Option<ParsedNftMetadata>,
    cache: &ConfirmationInfo,
) -> Result<ExtractedNftData> {
    let mut result = ExtractedNftData::default();

    let Some(onchain_metadata) = onchain_metadata else {
        return Ok(result);
    };

    if let Some(data_hash) = onchain_metadata.data_hash {
        if let Some(Data {
            thumbnail: Some(thumbnail),
            ..
        }) = cache.nft_data.get(&data_hash)
        {
            result.icon_url = Some(base64_data_uri(&thumbnail.icon, "image/png"));
        } else if let Some(db) = &db
            && let Some(icon) = db.icon(data_hash).await?
        {
            result.icon_url = Some(base64_data_uri(&icon.data, "image/png"));
        }
    }

    if let Some(metadata_hash) = onchain_metadata.metadata_hash {
        if let Some(metadata) = cache.nft_data.get(&metadata_hash) {
            let info = compute_nft_info(None, &metadata.blob);
            result.name = info.name;
            result.description = info.description;
            result.is_sensitive_content = info.sensitive_content;
        } else if let Some(db) = &db
            && let Some(metadata) = db.full_file_data(metadata_hash).await?
        {
            let info = compute_nft_info(None, &metadata.data);
            result.name = info.name;
        }
    }

    // The display name from on-chain metadata takes precedence over the file's name
    if onchain_metadata.display_name.is_some() {
        result.name = onchain_metadata.display_name;
    }

    Ok(result)
}

pub fn json_bundle(spend_bundle: &SpendBundle) -> SpendBundleJson {
    SpendBundleJson {
        coin_spends: spend_bundle.coin_spends.iter().map(json_spend).collect(),
        aggregated_signature: format!(
            "0x{}",
            hex::encode(spend_bundle.aggregated_signature.to_bytes())
        ),
    }
}

pub fn json_spend(coin_spend: &CoinSpend) -> CoinSpendJson {
    CoinSpendJson {
        coin: json_coin(&coin_spend.coin),
        puzzle_reveal: hex::encode(&coin_spend.puzzle_reveal),
        solution: hex::encode(&coin_spend.solution),
    }
}

pub fn json_coin(coin: &Coin) -> CoinJson {
    CoinJson {
        parent_coin_info: format!("0x{}", hex::encode(coin.parent_coin_info)),
        puzzle_hash: format!("0x{}", hex::encode(coin.puzzle_hash)),
        amount: Amount::u64(coin.amount),
    }
}

pub fn rust_bundle(spend_bundle: SpendBundleJson) -> Result<SpendBundle> {
    Ok(SpendBundle {
        coin_spends: spend_bundle
            .coin_spends
            .into_iter()
            .map(rust_spend)
            .collect::<Result<_>>()?,
        aggregated_signature: parse_signature(spend_bundle.aggregated_signature)?,
    })
}

pub fn rust_spend(coin_spend: CoinSpendJson) -> Result<CoinSpend> {
    Ok(CoinSpend {
        coin: rust_coin(coin_spend.coin)?,
        puzzle_reveal: parse_program(coin_spend.puzzle_reveal)?,
        solution: parse_program(coin_spend.solution)?,
    })
}

pub fn rust_coin(coin: CoinJson) -> Result<Coin> {
    Ok(Coin {
        parent_coin_info: parse_coin_id(coin.parent_coin_info)?,
        puzzle_hash: parse_hash(coin.puzzle_hash)?,
        amount: coin
            .amount
            .to_u64()
            .ok_or(Error::InvalidCoinAmount(coin.amount.to_string()))?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_owner_puzzle_hash() {
        let settlement_hash = SETTLEMENT_PAYMENT_HASH.into();
        let wallet_hash = Bytes32::new([1; 32]);

        let wallet_coin = Coin::new(Bytes32::new([2; 32]), wallet_hash, 1);
        let settlement = Coin::new(wallet_coin.coin_id(), settlement_hash, 1);
        let nested = Coin::new(settlement.coin_id(), settlement_hash, 1);
        let external = Coin::new(Bytes32::new([3; 32]), settlement_hash, 1);

        let input_coins: HashMap<Bytes32, Coin> = [wallet_coin, settlement, nested]
            .into_iter()
            .map(|coin| (coin.coin_id(), coin))
            .collect();

        assert_eq!(
            owner_puzzle_hash(wallet_coin, &input_coins),
            Some(wallet_hash)
        );
        assert_eq!(
            owner_puzzle_hash(settlement, &input_coins),
            Some(wallet_hash)
        );
        assert_eq!(owner_puzzle_hash(nested, &input_coins), Some(wallet_hash));
        assert_eq!(owner_puzzle_hash(external, &input_coins), None);
    }
}
