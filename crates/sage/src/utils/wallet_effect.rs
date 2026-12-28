use std::collections::{HashMap, HashSet};

use chia_wallet_sdk::{prelude::*, puzzles::SETTLEMENT_PAYMENT_HASH};
use sage_api::{Asset, TransactionSummary, ViewCoinSpends};
use sage_database::SerializedDidInfo;
use sage_wallet::{ChildKind, CoinKind, Transaction, TransactionOutput};

use crate::{ConfirmationInfo, Error, Result, Sage, rust_spend};

/// What signing coin spends does to the open wallet, for the user to approve.
#[derive(Debug)]
pub struct SpendPreview {
    pub summary: TransactionSummary,
    pub effect: WalletEffect,
}

#[derive(Debug, Default)]
pub struct WalletEffect {
    /// What the wallet gives up, counting only what comes back from its own coins.
    pub sending: Vec<(Asset, u128)>,
    /// What other coins pay the wallet. Those spends may never happen, or may change.
    pub receiving: Vec<(Asset, u128)>,
    /// The outputs, by coin ID, that only the wallet can spend.
    pub kept: HashSet<String>,
    /// Whether it spends coins that don't look like the wallet's, so they aren't counted.
    pub has_other_coins: bool,
}

impl Sage {
    pub async fn preview_coin_spends(&self, req: ViewCoinSpends) -> Result<SpendPreview> {
        let coin_spends = req.coin_spends.into_iter().map(rust_spend);
        let coin_spends = coin_spends.collect::<Result<Vec<_>>>()?;
        let transaction = Transaction::from_coin_spends(coin_spends.clone())?;
        let summary = self
            .summarize(coin_spends, ConfirmationInfo::default())
            .await?;
        let effect = self.wallet_effect(&transaction, &summary).await?;
        Ok(SpendPreview { summary, effect })
    }

    async fn wallet_effect(
        &self,
        transaction: &Transaction,
        summary: &TransactionSummary,
    ) -> Result<WalletEffect> {
        let db = &self.wallet()?.db;
        let coin_ids: Vec<Bytes32> = transaction
            .inputs
            .iter()
            .map(|input| input.coin_spend.coin.coin_id())
            .collect();
        let unspent: HashSet<Bytes32> = db
            .coins_by_ids(&coin_ids)
            .await?
            .into_iter()
            .filter(|row| row.spent_height.is_none())
            .map(|row| row.coin.coin_id())
            .collect();

        let mut assets = HashMap::new();
        if let Some(xch) = db.asset(Bytes32::default()).await? {
            assets.insert(Bytes32::default(), self.encode_asset(xch)?);
        }

        let mut spends = Vec::new();
        for ((input, shown), &coin_id) in transaction
            .inputs
            .iter()
            .zip(&summary.inputs)
            .zip(&coin_ids)
        {
            let coin = input.coin_spend.coin;
            let (asset, p2_puzzle_hash) = match &input.kind {
                CoinKind::Unknown | CoinKind::Launcher => (Bytes32::default(), coin.puzzle_hash),
                CoinKind::Cat { info } => (info.asset_id, info.p2_puzzle_hash),
                CoinKind::Did { info } => (info.launcher_id, info.p2_puzzle_hash),
                CoinKind::Nft { info, .. } => (info.launcher_id, info.p2_puzzle_hash),
                CoinKind::Option { info } => (info.launcher_id, info.p2_puzzle_hash),
            };
            if let Some(shown) = &shown.asset {
                assets.entry(asset).or_insert_with(|| shown.clone());
            }

            let mut outputs = Vec::new();
            for output in &input.outputs {
                let (asset, owners) = output_owners(&input.kind, output);
                let mut kept = true;
                for owner in owners {
                    kept &= db.is_custody_p2_puzzle_hash(owner).await?;
                }
                outputs.push(Output {
                    coin_id: output.coin.coin_id(),
                    asset,
                    value: value(&input.kind, output.coin.amount),
                    kept,
                });
            }

            let owner = if db.is_p2_puzzle_hash(p2_puzzle_hash).await? {
                if !unspent.contains(&coin_id) {
                    Owner::Claimed
                } else if db.is_custody_p2_puzzle_hash(p2_puzzle_hash).await? {
                    Owner::Wallet
                } else {
                    Owner::Shared
                }
            } else if p2_puzzle_hash == SETTLEMENT_PAYMENT_HASH.into() {
                Owner::Anyone
            } else {
                Owner::Other
            };

            spends.push(Spend {
                coin_id,
                asset,
                value: value(&input.kind, coin.amount),
                owner,
                outputs,
            });
        }

        let totals = totals(&spends);
        // An amount that can't be named must not go missing.
        let named = |amounts: Vec<(Bytes32, u128)>| {
            let named = amounts.into_iter().map(|(asset, amount)| {
                let asset = assets.get(&asset).ok_or(Error::MissingAssetId)?;
                Ok((asset.clone(), amount))
            });
            named.collect::<Result<Vec<_>>>()
        };
        Ok(WalletEffect {
            sending: named(totals.sending)?,
            receiving: named(totals.receiving)?,
            kept: spends
                .iter()
                .flat_map(|spend| &spend.outputs)
                .filter(|output| output.kept)
                .map(|output| hex::encode(output.coin_id))
                .collect(),
            has_other_coins: totals.has_other_coins,
        })
    }
}

/// The asset an output holds and the puzzle hashes that can spend it. If the output isn't in the
/// same form as the coin that made it, that's its whole puzzle hash, which is only ever the wallet's
/// for XCH.
fn output_owners(parent: &CoinKind, output: &TransactionOutput) -> (Bytes32, Vec<Bytes32>) {
    let asset = match (parent, &output.kind) {
        (CoinKind::Cat { info: parent }, ChildKind::Cat { info, .. })
            if *parent
                == (CatInfo {
                    p2_puzzle_hash: parent.p2_puzzle_hash,
                    ..*info
                }) =>
        {
            info.asset_id
        }
        (CoinKind::Did { info: parent }, ChildKind::Did { info, .. })
            if recovery(parent) == recovery(info) =>
        {
            info.launcher_id
        }
        (CoinKind::Nft { .. }, ChildKind::Nft { info, .. }) => info.launcher_id,
        (CoinKind::Option { .. }, ChildKind::Option { info, .. }) => info.launcher_id,
        (_, ChildKind::Clawback { .. } | ChildKind::ClawbackV1 { .. }) => Bytes32::default(),
        _ => return (Bytes32::default(), vec![output.coin.puzzle_hash]),
    };
    // A clawback has two owners.
    (asset, output.kind.custody_p2_puzzle_hashes())
}

fn recovery(info: &SerializedDidInfo) -> (Option<Bytes32>, u64) {
    (info.recovery_list_hash, info.num_verifications_required)
}

/// NFTs, DIDs and options count as one, whatever their coin's amount.
fn value(kind: &CoinKind, amount: u64) -> u128 {
    match kind {
        CoinKind::Did { .. } | CoinKind::Nft { .. } | CoinKind::Option { .. } => 1,
        CoinKind::Unknown | CoinKind::Launcher | CoinKind::Cat { .. } => amount.into(),
    }
}

/// Who can spend a coin, as far as the wallet knows.
#[derive(Clone, Copy, PartialEq)]
enum Owner {
    /// Only the wallet, which has it unspent in its database.
    Wallet,
    /// The wallet, which has it unspent in its database, or someone else.
    Shared,
    /// The wallet, going by its puzzle hash, but the wallet doesn't have it. Anyone can make one up.
    Claimed,
    /// A settlement coin.
    Anyone,
    Other,
}

struct Spend {
    coin_id: Bytes32,
    asset: Bytes32,
    value: u128,
    owner: Owner,
    outputs: Vec<Output>,
}

struct Output {
    coin_id: Bytes32,
    asset: Bytes32,
    value: u128,
    kept: bool,
}

#[derive(Debug, Default, PartialEq)]
struct Totals {
    sending: Vec<(Bytes32, u128)>,
    receiving: Vec<(Bytes32, u128)>,
    has_other_coins: bool,
}

/// How a coin's value counts for the wallet.
#[derive(Clone, Copy, PartialEq)]
enum Source {
    /// A coin the wallet really has, and only it can spend.
    Held,
    /// A coin that may not exist, or that someone else can spend too, so it can't make up for
    /// more than itself.
    Claimed,
    /// A coin that can't exist until the wallet's own spends happen, counted as sent by them.
    Sent,
    /// Like `Sent`, but paid back to the wallet, so it's counted as received.
    Returned,
    /// Someone else's coin. Whoever sends the transaction can leave its spend out.
    Other,
}

/// How to count a spend of a coin that this transaction created as `created`, if it did.
fn source(spend: &Spend, created: Option<Source>) -> Source {
    match (spend.owner, created) {
        // These exist already, so they can be spent without the spend that's said to create them.
        (Owner::Wallet, _) => Source::Held,
        (Owner::Shared, _) | (Owner::Claimed, Some(Source::Other) | None) => Source::Claimed,
        (_, created) => created.unwrap_or(Source::Other),
    }
}

/// Adds up a transaction for the wallet, as if every spend the wallet doesn't sign were left out.
fn totals(spends: &[Spend]) -> Totals {
    let mut own = Amounts::default();
    let mut other = Amounts::default();
    let mut totals = Totals::default();

    let mut created: HashMap<Bytes32, Source> = HashMap::new();
    let mut waiting: Vec<&Spend> = spends.iter().collect();

    while !waiting.is_empty() {
        let unspent: HashSet<Bytes32> = waiting
            .iter()
            .flat_map(|spend| &spend.outputs)
            .map(|output| output.coin_id)
            .collect();
        // Parents first. A coin can't be its own ancestor, so there's always one.
        let (ready, rest): (Vec<_>, Vec<_>) = waiting
            .into_iter()
            .partition(|spend| !unspent.contains(&spend.coin_id));
        if ready.is_empty() {
            break;
        }
        waiting = rest;

        for spend in ready {
            let parent = created.get(&spend.coin_id).copied();
            let source = source(spend, parent);
            if parent.is_none() && source == Source::Other {
                totals.has_other_coins |= spend.owner != Owner::Anyone;
            }
            match source {
                Source::Held | Source::Claimed => own.add(spend.asset, -signed(spend.value)),
                Source::Returned => other.add(spend.asset, -signed(spend.value)),
                Source::Sent | Source::Other => {}
            }

            let mut allowance = spend.value;
            for output in &spend.outputs {
                let source = match source {
                    Source::Held if output.kept => Source::Held,
                    Source::Claimed
                        if output.kept
                            && output.asset == spend.asset
                            && output.value <= allowance =>
                    {
                        allowance -= output.value;
                        Source::Claimed
                    }
                    Source::Sent | Source::Returned if output.kept => Source::Returned,
                    Source::Held | Source::Sent | Source::Returned => Source::Sent,
                    Source::Claimed | Source::Other => Source::Other,
                };
                match source {
                    Source::Held | Source::Claimed => own.add(output.asset, signed(output.value)),
                    _ if output.kept => other.add(output.asset, signed(output.value)),
                    _ => {}
                }
                created.insert(output.coin_id, source);
            }
        }
    }

    // The wallet's own coins can only gain what other coins pay for.
    for (asset, amount) in own.0 {
        if amount < 0 {
            totals.sending.push((asset, amount.unsigned_abs()));
        } else {
            other.add(asset, amount);
        }
    }
    let received = other.0.into_iter().filter(|(_, amount)| *amount > 0);
    totals.receiving = received
        .map(|(asset, amount)| (asset, amount.unsigned_abs()))
        .collect();
    totals
}

fn signed(value: u128) -> i128 {
    i128::try_from(value).unwrap_or(i128::MAX)
}

/// Amounts by asset, in the order the assets came up.
#[derive(Default)]
struct Amounts(Vec<(Bytes32, i128)>);

impl Amounts {
    fn add(&mut self, asset: Bytes32, amount: i128) {
        match self.0.iter_mut().find(|(known, _)| *known == asset) {
            Some((_, total)) => *total = total.saturating_add(amount),
            None => self.0.push((asset, amount)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const XCH: Bytes32 = Bytes32::new([0; 32]);

    fn id(id: u8) -> Bytes32 {
        Bytes32::new([id; 32])
    }

    /// A coin the wallet holds, with outputs as ID, amount and whether the wallet keeps it.
    fn held(coin_id: u8, asset: Bytes32, value: u128, outputs: &[(u8, u128, bool)]) -> Spend {
        let output = |&(coin_id, value, kept): &(u8, u128, bool)| Output {
            coin_id: id(coin_id),
            asset,
            value,
            kept,
        };
        Spend {
            coin_id: id(coin_id),
            asset,
            value,
            owner: Owner::Wallet,
            outputs: outputs.iter().map(output).collect(),
        }
    }

    fn other(coin_id: u8, asset: Bytes32, value: u128, outputs: &[(u8, u128, bool)]) -> Spend {
        Spend {
            owner: Owner::Other,
            ..held(coin_id, asset, value, outputs)
        }
    }

    fn sends(amount: u128) -> Totals {
        Totals {
            sending: vec![(XCH, amount)],
            ..Totals::default()
        }
    }

    #[test]
    fn change_and_the_fee_are_counted_across_the_wallets_coins() {
        let spends = [
            held(1, XCH, 1000, &[(11, 600, false), (12, 450, true)]),
            held(2, XCH, 100, &[]),
        ];
        assert_eq!(totals(&spends), sends(650));

        // Moving coins within the wallet changes nothing.
        let merge = [held(1, XCH, 1, &[(11, 3, true)]), held(2, XCH, 2, &[])];
        assert_eq!(totals(&merge), Totals::default());
    }

    #[test]
    fn payments_from_other_coins_never_make_up_for_what_leaves() {
        let theirs = other(2, XCH, 100, &[(21, 100, true)]);
        let expected = Totals {
            receiving: vec![(XCH, 100)],
            has_other_coins: true,
            ..sends(100)
        };
        assert_eq!(totals(&[held(1, XCH, 100, &[]), theirs]), expected);

        // Nor does a made-up coin with one of the wallet's addresses.
        let made_up = Spend {
            owner: Owner::Claimed,
            ..held(2, XCH, 1, &[(21, 101, true)])
        };
        let result = totals(&[held(1, XCH, 100, &[]), made_up]);
        assert_eq!(result.sending, [(XCH, 101)]);
        assert_eq!(result.receiving, [(XCH, 101)]);
    }

    #[test]
    fn value_that_passes_through_a_coin_anyone_can_spend_counts_as_sent() {
        let settlement = Spend {
            owner: Owner::Anyone,
            ..other(11, XCH, 100, &[(12, 100, true)])
        };
        // Listed before its parent, to check that the order doesn't matter.
        let result = totals(&[settlement, held(1, XCH, 100, &[(11, 100, false)])]);
        let expected = Totals {
            receiving: vec![(XCH, 100)],
            ..sends(100)
        };
        assert_eq!(result, expected);
    }

    #[test]
    fn a_coin_that_is_spent_again_is_counted_once() {
        let new = |spend| Spend {
            owner: Owner::Claimed,
            ..spend
        };
        let through_own = [
            held(1, XCH, 100, &[(11, 100, true)]),
            new(held(11, XCH, 100, &[(12, 40, true)])),
        ];
        assert_eq!(totals(&through_own), sends(60));

        // A coin that comes back through one that anyone can spend, and is sent on.
        let through_other = [
            held(1, XCH, 100, &[(11, 100, false)]),
            other(11, XCH, 100, &[(12, 100, true)]),
            new(held(12, XCH, 100, &[])),
        ];
        assert_eq!(totals(&through_other), sends(100));
    }

    #[test]
    fn including_the_spend_that_made_a_coin_does_not_hide_that_it_leaves() {
        let parent = || other(1, XCH, 100, &[(11, 100, true)]);
        let shared = Spend {
            owner: Owner::Shared,
            ..held(11, XCH, 100, &[])
        };
        let not_synced = Spend {
            owner: Owner::Claimed,
            ..held(11, XCH, 100, &[])
        };
        for coin in [held(11, XCH, 100, &[]), shared, not_synced] {
            assert_eq!(totals(&[parent(), coin]).sending, [(XCH, 100)]);
        }

        // The same if the output isn't kept, as for a clawback.
        let parent = other(1, XCH, 100, &[(11, 100, false)]);
        let shared = Spend {
            owner: Owner::Shared,
            ..held(11, XCH, 100, &[])
        };
        assert_eq!(totals(&[parent, shared]).sending, [(XCH, 100)]);

        // Or if the wallet made it in a past transaction.
        let parent = Spend {
            owner: Owner::Claimed,
            ..held(1, XCH, 100, &[(11, 100, true)])
        };
        let result = totals(&[parent, held(11, XCH, 100, &[])]);
        assert_eq!(result.sending, [(XCH, 100)]);
    }
}
