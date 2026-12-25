use std::{borrow::Cow, time::Duration};

use chia_wallet_sdk::{
    chia::consensus::{
        consensus_constants::ConsensusConstants, owned_conditions::OwnedSpendBundleConditions,
    },
    coinset::{ChiaRpcClient, GetFeeEstimateResponse},
    driver::{MIN_FEE_PER_COST, spend_bundle_conditions},
    prelude::*,
};
use sage_api::{FeeTier, FeeTierName};
use sage_config::InheritedNetwork;
use sage_wallet::{MadePartialOffer, PreSplitOffer, TakenOffer, VaultCreation, coinset_client};
use tokio::time::timeout;
use tracing::warn;

use crate::{Error, MadeVaultOperation, Result, Sage};

/// The most times a transaction is rebuilt to find a fee that covers its cost. Each rebuild
/// raises the fee by what the previous attempt was missing, and the fee never goes down, so it
/// normally settles within two or three attempts.
const MAX_FEE_ATTEMPTS: usize = 8;

/// How much more a transaction has to pay than the one that it replaces, or nodes turn it down.
const MIN_FEE_INCREASE: u64 = 10_000_000;

/// The fee rate, in mojos per cost, that a transaction is priced at when the wallet calculates
/// its fee. It's the minimum at which farmers that enforce a minimum block fee include it in a
/// block, and a full mempool admits it.
pub const RECOMMENDED_FEE_PER_COST: u64 = MIN_FEE_PER_COST;

/// The fee tiers that Coinset estimates rates for, fastest first, with the time in seconds
/// that a transaction paying each is expected to be confirmed within.
const FEE_TIERS: [(FeeTierName, u64); 3] = [
    (FeeTierName::Fast, 60),
    (FeeTierName::Standard, 5 * 60),
    (FeeTierName::Economy, 60 * 60),
];

/// The target times of [`FEE_TIERS`], in the same order.
const FEE_TIER_TARGET_TIMES: [u64; FEE_TIERS.len()] = {
    let mut target_times = [0; FEE_TIERS.len()];
    let mut i = 0;
    while i < FEE_TIERS.len() {
        target_times[i] = FEE_TIERS[i].1;
        i += 1;
    }
    target_times
};

/// The cost that fee estimates are requested for, which is about that of a typical
/// transaction. An estimate is a fee for this cost, so it's divided by it to get a rate.
const FEE_ESTIMATE_COST: u64 = 50_000_000;

/// How long a request for fee estimates can take before the estimates are left out.
const FEE_ESTIMATE_TIMEOUT: Duration = Duration::from_secs(5);

/// A transaction built by [`build_with_fee`], which can be priced from its coin spends.
pub(crate) trait PricedTransaction {
    /// Every coin spend of the transaction as it will be submitted, so that its cost and the
    /// fee it pays can be calculated. It's empty if there's no transaction to pay for.
    fn priced_coin_spends(&self) -> Cow<'_, [CoinSpend]>;
}

impl PricedTransaction for Vec<CoinSpend> {
    fn priced_coin_spends(&self) -> Cow<'_, [CoinSpend]> {
        Cow::Borrowed(self)
    }
}

impl<T> PricedTransaction for (Vec<CoinSpend>, T) {
    fn priced_coin_spends(&self) -> Cow<'_, [CoinSpend]> {
        Cow::Borrowed(&self.0)
    }
}

/// A taken offer is submitted together with the maker's spends, which pay for part of the cost
/// and may pay part of the fee.
impl PricedTransaction for TakenOffer {
    fn priced_coin_spends(&self) -> Cow<'_, [CoinSpend]> {
        Cow::Owned(
            [
                self.offer.spend_bundle().coin_spends.as_slice(),
                self.spend_bundle.coin_spends.as_slice(),
            ]
            .concat(),
        )
    }
}

impl PricedTransaction for MadePartialOffer {
    fn priced_coin_spends(&self) -> Cow<'_, [CoinSpend]> {
        Cow::Borrowed(&self.coin_spends)
    }
}

impl PricedTransaction for VaultCreation {
    fn priced_coin_spends(&self) -> Cow<'_, [CoinSpend]> {
        Cow::Borrowed(&self.coin_spends)
    }
}

impl PricedTransaction for MadeVaultOperation {
    fn priced_coin_spends(&self) -> Cow<'_, [CoinSpend]> {
        Cow::Borrowed(&self.coin_spends)
    }
}

/// Only the transaction that splits an offer's coins is priced, since the offer's own cost
/// isn't known until it's taken. If nothing needed splitting, there's nothing to pay for.
impl PricedTransaction for PreSplitOffer {
    fn priced_coin_spends(&self) -> Cow<'_, [CoinSpend]> {
        Cow::Borrowed(self.split_coin_spends.as_deref().unwrap_or_default())
    }
}

/// How a transaction's cost is calculated: the consensus rules of the network, and the height
/// the transaction is expected to enter the mempool at.
#[derive(Debug, Clone, Copy)]
pub(crate) struct CostRules {
    constants: &'static ConsensusConstants,
    height: Option<u32>,
}

impl CostRules {
    /// The cost the mempool charges for the coin spends, and the fee they pay.
    fn price(&self, coin_spends: &[CoinSpend]) -> Result<(u64, u64)> {
        let conditions = |height| spend_bundle_conditions(coin_spends, self.constants, height);

        // Without a height, the cost is the higher of the costs on either side of the 3.0 hard
        // fork, as the SDK's `spend_bundle_cost` prices it. The fee is the same on both sides.
        let fork_height = self.constants.hard_fork2_height;
        let (cost, conditions) = if let Some(height) = self.height {
            let conditions = conditions(height)?;
            (conditions.cost, conditions)
        } else {
            let after = conditions(fork_height)?;
            let before = match fork_height.checked_sub(1) {
                Some(height) => conditions(height)?.cost,
                None => after.cost,
            };
            (before.max(after.cost), after)
        };

        Ok((cost, paid_fee(&conditions)?))
    }

    /// The fee that the coin spends pay.
    pub(crate) fn fee(&self, coin_spends: &[CoinSpend]) -> Result<u64> {
        self.price(coin_spends).map(|(_, fee)| fee)
    }

    /// The cost the mempool charges for the coin spends, or `None` if they aren't a complete
    /// transaction, such as one side of an offer. It's the cost the fee is priced against.
    pub(crate) fn cost(&self, coin_spends: &[CoinSpend]) -> Option<u64> {
        self.price(coin_spends).ok().map(|(cost, _)| cost)
    }
}

/// The fee a transaction pays: the value of the coins it spends minus the value of those it
/// creates.
fn paid_fee(conditions: &OwnedSpendBundleConditions) -> Result<u64> {
    conditions
        .removal_amount
        .checked_sub(conditions.addition_amount)
        .and_then(|fee| u64::try_from(fee).ok())
        .ok_or_else(|| {
            Error::InvalidAmount("the transaction creates more than it spends".to_string())
        })
}

/// The least that a transaction with the given cost has to pay to replace one that nodes already have.
/// They only take one that pays both enough more in total and more for its cost.
fn lowest_replacement_fee(replaced: (u64, u64), cost: u64) -> u64 {
    let (replaced_cost, replaced_fee) = replaced;
    let same_rate = u128::from(replaced_fee) * u128::from(cost) / u128::from(replaced_cost.max(1));

    replaced_fee
        .saturating_add(MIN_FEE_INCREASE)
        .max(u64::try_from(same_rate + 1).unwrap_or(u64::MAX))
}

/// What's left of `amount` once `fee` is taken out of it, for a transaction whose fee is
/// deducted from the amount it sends.
pub(crate) fn amount_after_fee(amount: u64, fee: u64) -> Result<u64> {
    amount
        .checked_sub(fee)
        .filter(|&amount| amount > 0)
        .ok_or_else(|| {
            Error::InvalidAmount(format!(
                "the amount of {amount} mojos doesn't cover the fee of {fee} mojos"
            ))
        })
}

/// Returns the fee, in mojos, for a transaction with the given cost at the given rate in mojos
/// per cost, rounded up.
fn fee_for_cost(cost: u64, fee_per_cost: f64) -> u64 {
    #[allow(
        clippy::cast_precision_loss,
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss
    )]
    let fee = (cost as f64 * fee_per_cost).ceil() as u64;
    fee
}

/// The fee tiers for Coinset's estimates, or none if it isn't synced or didn't estimate every
/// tier.
///
/// Each rate is at least the minimum fee rate, so a transaction paying it is included in blocks
/// by farmers that enforce a minimum fee, and a faster tier's rate is never below a slower
/// tier's. Rates are rounded up to a hundredth of a
/// mojo per cost, so they're shown as they're paid.
fn fee_tiers(response: &GetFeeEstimateResponse) -> Vec<FeeTier> {
    if !response.success
        || response.full_node_synced == Some(false)
        || response.target_times != FEE_TIER_TARGET_TIMES
        || response.estimates.len() != FEE_TIERS.len()
    {
        return Vec::new();
    }

    // `current_fee_rate` isn't used as a floor: it's the estimate for the next block, the
    // same as the fastest tier's, rather than the least the mempool admits.
    #[allow(clippy::cast_precision_loss)]
    let minimum = MIN_FEE_PER_COST as f64;

    // From the slowest tier to the fastest, so that each is at least the one before it.
    let mut floor = minimum;

    let mut tiers: Vec<FeeTier> = FEE_TIERS
        .iter()
        .zip(&response.estimates)
        .rev()
        .map(|(&(name, target_time), &estimate)| {
            // Rounded up in whole mojos rather than as a float, where a rate of exactly 5.11
            // can be 511.00000000000006 hundredths and round up to 5.12.
            let hundredths = estimate.div_ceil(FEE_ESTIMATE_COST / 100);
            #[allow(clippy::cast_precision_loss)]
            let fee_per_cost = (hundredths as f64 / 100.0).max(floor);
            floor = fee_per_cost;

            FeeTier {
                name,
                target_time,
                fee_per_cost,
            }
        })
        .collect();

    tiers.reverse();
    tiers
}

impl Sage {
    /// The fee tiers estimated by the network's Coinset API, or by [`Sage::fee_estimator`] if
    /// it's set. There are none for a network that Coinset doesn't serve, or if the estimate
    /// can't be fetched. Tests never use the real Coinset API.
    pub(crate) async fn fee_tiers(&self) -> Vec<FeeTier> {
        let client = match &self.fee_estimator {
            Some(client) => Some(client.clone()),
            None if self.test => None,
            None => coinset_client(self.network()),
        };

        let Some(client) = client else {
            return Vec::new();
        };

        let request = client.get_fee_estimate(FEE_ESTIMATE_COST, FEE_TIER_TARGET_TIMES.to_vec());

        match timeout(FEE_ESTIMATE_TIMEOUT, request).await {
            Ok(Ok(response)) => {
                let tiers = fee_tiers(&response);

                if tiers.is_empty() {
                    warn!(
                        "Coinset didn't estimate fees: {}",
                        response
                            .error
                            .as_deref()
                            .unwrap_or("not synced, or an unexpected response")
                    );
                }

                tiers
            }
            Ok(Err(error)) => {
                warn!("Couldn't fetch fee estimates from Coinset: {error}");
                Vec::new()
            }
            Err(_) => {
                warn!("Timed out fetching fee estimates from Coinset");
                Vec::new()
            }
        }
    }

    /// The rules a transaction created now is priced with. The cost depends on the height
    /// because the 3.0 hard fork changes it, so when no peak is known yet, the transaction is
    /// priced at the higher of the costs on either side of the fork.
    pub(crate) async fn cost_rules(&self) -> Result<CostRules> {
        let network = self.network();

        let (constants, known_network) = match network.same_chain_as() {
            Some(InheritedNetwork::Mainnet) => (&MAINNET_CONSTANTS, true),
            Some(InheritedNetwork::Testnet11) => (&TESTNET11_CONSTANTS, true),
            None => (&MAINNET_CONSTANTS, false),
        };

        // The fork heights of a network that isn't mainnet or testnet11 aren't known, so it's
        // priced at the higher of the two costs whatever its height.
        let height = if known_network {
            let peak = self.peer_state.lock().await.peak();

            match peak {
                Some((height, _)) => Some(height),
                None => self
                    .wallet()?
                    .db
                    .latest_peak()
                    .await?
                    .map(|(height, _)| height),
            }
        } else {
            None
        };

        Ok(CostRules { constants, height })
    }

    /// Starts pricing a transaction with a fee of `fee`, and at `fee_per_cost` mojos per cost
    /// if it's set. If it replaces a transaction that nodes may already have, those are the coin
    /// spends in `replaced`, which is empty otherwise. Use it through [`build_with_fee`].
    pub(crate) async fn fee_pricer(
        &self,
        fee: u64,
        fee_per_cost: Option<f64>,
        replaced: &[CoinSpend],
    ) -> Result<FeePricer> {
        if let Some(fee_per_cost) = fee_per_cost
            && (!fee_per_cost.is_finite() || fee_per_cost < 0.0)
        {
            return Err(Error::InvalidAmount(format!(
                "fee per cost must be a non-negative number, not {fee_per_cost}"
            )));
        }

        let rules = if fee_per_cost.is_some() || !replaced.is_empty() {
            Some(self.cost_rules().await?)
        } else {
            None
        };

        FeePricer::new(fee, fee_per_cost, rules, replaced)
    }
}

/// Finds the fee for a transaction that's rebuilt until its fee covers its cost. See
/// [`build_with_fee`].
#[derive(Debug, Clone, Copy)]
pub(crate) struct FeePricer {
    fee: u64,
    fee_per_cost: Option<f64>,
    /// Only needed if the fee depends on the cost.
    rules: Option<CostRules>,
    /// The cost and fee of the transaction that this one replaces.
    replaced: Option<(u64, u64)>,
    attempts: usize,
}

impl FeePricer {
    fn new(
        fee: u64,
        fee_per_cost: Option<f64>,
        rules: Option<CostRules>,
        replaced: &[CoinSpend],
    ) -> Result<Self> {
        let replaced = match rules {
            Some(rules) if !replaced.is_empty() => Some(rules.price(replaced)?),
            _ => None,
        };

        Ok(Self {
            fee,
            fee_per_cost,
            rules,
            replaced,
            attempts: 0,
        })
    }

    /// The fee to build the next attempt with.
    pub(crate) fn fee(&self) -> u64 {
        self.fee
    }

    /// Returns whether the transaction's fee covers its cost. If it doesn't, the fee is raised
    /// by the difference for the next attempt. An exact fee is left to the user, so it's an error if
    /// that's too low to replace what it's supposed to, once it's known what would be enough.
    pub(crate) fn covers(&mut self, transaction: &impl PricedTransaction) -> Result<bool> {
        let Some(rules) = self.rules else {
            return Ok(true);
        };

        let coin_spends = transaction.priced_coin_spends();

        if coin_spends.is_empty() {
            return Ok(true);
        }

        let (cost, paid) = rules.price(&coin_spends)?;
        let lowest_fee = self
            .replaced
            .map_or(0, |replaced| lowest_replacement_fee(replaced, cost));
        let needed = self.fee_per_cost.map_or(lowest_fee, |fee_per_cost| {
            fee_for_cost(cost, fee_per_cost).max(lowest_fee)
        });

        if paid >= needed {
            // Another coin can make the transaction cost more, so this is only known by now.
            if self.fee_per_cost.is_none() && self.attempts > 0 {
                return Err(Error::VaultFeeNotRaised(paid));
            }

            return Ok(true);
        }

        self.attempts += 1;

        if self.attempts >= MAX_FEE_ATTEMPTS {
            return Err(DriverError::FeeDidNotConverge.into());
        }

        self.fee = self
            .fee
            .checked_add(needed - paid)
            .ok_or_else(|| Error::InvalidAmount("the fee overflows".to_string()))?;

        Ok(false)
    }
}

/// Builds a transaction with `$build`, which can use the fee to pay as `$fee`, and evaluates to
/// it.
///
/// Without a fee rate, it's built once with `$base_fee`. With one, `$base_fee` is the least it
/// pays: the transaction is rebuilt with a higher fee until the fee it pays, including any fee
/// already paid by spends it doesn't add (such as the maker's side of an offer), covers its cost
/// at `$fee_per_cost` mojos per cost. Adding a coin to pay the fee raises the cost, so this
/// normally takes two or three attempts. The fee only grows between attempts, and the loop
/// stops at the first attempt whose fee covers its cost. Since a higher fee can change which
/// coins are selected, that fee can be a little more than the final coins need.
///
/// If it replaces a transaction that nodes may already have, `replacing` is followed by the coin
/// spends of that one, or an empty slice if there turns out not to be one. With a fee rate, it also
/// pays enough for nodes to take it instead then. Without one, `$base_fee` is never changed. If
/// that's too low, it's only rebuilt to find out what would be enough, which the error says.
///
/// It's a macro rather than a function taking an async closure, since the futures of async
/// closures that borrow aren't `Send`, which the RPC server needs.
macro_rules! build_with_fee {
    ($sage:expr, $base_fee:expr, $fee_per_cost:expr, |$fee:ident| $build:expr) => {
        build_with_fee!($sage, $base_fee, $fee_per_cost, replacing & [], |$fee| {
            $build
        })
    };
    ($sage:expr, $base_fee:expr, $fee_per_cost:expr, replacing $replaced:expr, |$fee:ident| $build:expr) => {{
        let mut pricer = $sage
            .fee_pricer($base_fee, $fee_per_cost, $replaced)
            .await?;

        loop {
            let $fee = pricer.fee();
            let transaction = $build;

            if pricer.covers(&transaction)? {
                break transaction;
            }
        }
    }};
}

pub(crate) use build_with_fee;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_amount_after_fee() {
        assert_eq!(amount_after_fee(1_000, 300).ok(), Some(700));
        assert!(amount_after_fee(1_000, 1_000).is_err());
        assert!(amount_after_fee(1_000, 1_001).is_err());
    }

    /// Coins that anyone can spend, which create `created` between them.
    fn spends(coins: u8, amount: u64, created: u64) -> Vec<CoinSpend> {
        let mut allocator = Allocator::new();
        let mut spends = Vec::new();

        for id in 0..coins {
            let conditions = if id == 0 && created > 0 {
                Conditions::new().create_coin(Bytes32::default(), created, Memos::None)
            } else {
                Conditions::new()
            };
            let solution = conditions
                .to_clvm(&mut allocator)
                .expect("it can be allocated");

            spends.push(CoinSpend::new(
                Coin::new(Bytes32::new([id; 32]), 1_u8.tree_hash().into(), amount),
                Program::from(vec![1]),
                Program::from_clvm(&allocator, solution).expect("it can be serialized"),
            ));
        }

        spends
    }

    fn rules() -> CostRules {
        CostRules {
            constants: &MAINNET_CONSTANTS,
            height: Some(8_000_000),
        }
    }

    #[test]
    fn test_lowest_replacement_fee() {
        // The same cost only has to pay the least that's more.
        assert_eq!(lowest_replacement_fee((1_000, 500), 1_000), 10_000_500);
        assert_eq!(lowest_replacement_fee((1_000, 0), 5_000), 10_000_000);

        // Twice the cost has to pay more than twice as much, even though that's far above it.
        let paid = 100_000_000;
        assert_eq!(lowest_replacement_fee((1_000, paid), 2_000), 200_000_001);
        assert_eq!(lowest_replacement_fee((1_000, paid), 500), 110_000_000);
        assert_eq!(lowest_replacement_fee((3, paid), 10), 333_333_334);
        assert_eq!(lowest_replacement_fee((1, u64::MAX), 2), u64::MAX);
    }

    #[test]
    fn test_replacing_with_a_higher_cost() -> Result<()> {
        let amount = 1_000_000_000;
        let replaced = spends(1, amount, amount - 100_000_000);
        let (replaced_cost, replaced_fee) = rules().price(&replaced)?;
        assert_eq!(replaced_fee, 100_000_000);

        // It takes another coin now, so it's not enough to pay a bit more in total.
        let build = |fee| spends(3, amount, 3 * amount - fee);
        let (cost, _) = rules().price(&build(0))?;
        let same_rate = 100_000_000 * cost / replaced_cost;
        assert!(
            same_rate > 110_000_000,
            "{cost} isn't enough above {replaced_cost}"
        );

        let mut pricer = FeePricer::new(0, Some(0.0), Some(rules()), &replaced)?;
        while !pricer.covers(&build(pricer.fee()))? {}
        let paid = rules().fee(&build(pricer.fee()))?;
        assert!(
            paid > same_rate && paid < same_rate + 1_000_000,
            "{paid}, not {same_rate}"
        );

        // An exact fee isn't changed.
        let exact = |fee, build: &dyn Fn(u64) -> Vec<CoinSpend>| -> Result<u64> {
            let mut pricer = FeePricer::new(fee, None, Some(rules()), &replaced)?;
            while !pricer.covers(&build(pricer.fee()))? {}
            Ok(pricer.fee())
        };
        assert_eq!(exact(paid, &build)?, paid);

        // If it's too low, the error says what's enough, even if that takes another coin.
        let build_with_more = |fee| {
            let coins = if fee < 110_000_000 { 1 } else { 3 };
            spends(coins, amount, u64::from(coins) * amount - fee)
        };
        for fee in [0, 110_000_000, paid - 1] {
            for build in [&build as &dyn Fn(u64) -> Vec<CoinSpend>, &build_with_more] {
                let result = exact(fee, build);
                assert!(
                    matches!(result, Err(Error::VaultFeeNotRaised(least)) if least == paid),
                    "{result:?}, not {paid}"
                );
            }
        }

        // Without anything to replace, it's not looked at.
        let mut pricer = FeePricer::new(5, None, None, &[])?;
        assert!(pricer.covers(&build(5))?);
        Ok(())
    }

    fn estimate(estimates: [u64; 3], current_fee_rate: Option<f64>) -> GetFeeEstimateResponse {
        GetFeeEstimateResponse {
            estimates: estimates.to_vec(),
            target_times: FEE_TIER_TARGET_TIMES.to_vec(),
            current_fee_rate,
            mempool_size: None,
            mempool_max_size: None,
            full_node_synced: Some(true),
            last_tx_block_height: None,
            error: None,
            success: true,
        }
    }

    fn rates(tiers: &[FeeTier]) -> Vec<f64> {
        tiers.iter().map(|tier| tier.fee_per_cost).collect()
    }

    #[test]
    fn test_fee_tiers_use_the_estimates() {
        let tiers = fee_tiers(&estimate([1_000_000_000, 500_000_000, 300_000_000], None));

        assert_eq!(
            tiers.iter().map(|tier| tier.name).collect::<Vec<_>>(),
            [
                FeeTierName::Fast,
                FeeTierName::Standard,
                FeeTierName::Economy
            ]
        );
        assert_eq!(
            tiers
                .iter()
                .map(|tier| tier.target_time)
                .collect::<Vec<_>>(),
            [60, 300, 3600]
        );
        assert_eq!(rates(&tiers), [20.0, 10.0, 6.0]);
    }

    #[test]
    fn test_fee_tiers_without_a_sync_status() {
        // A response that doesn't say whether the node is synced is still used.
        let mut response = estimate([1_000_000_000, 500_000_000, 300_000_000], None);
        response.full_node_synced = None;
        assert_eq!(rates(&fee_tiers(&response)), [20.0, 10.0, 6.0]);
    }

    #[test]
    fn test_fee_tiers_are_at_least_the_minimum() {
        let tiers = fee_tiers(&estimate([100_000_000, 0, 0], Some(2.0)));
        assert_eq!(rates(&tiers), [5.0, 5.0, 5.0]);

        // As Coinset reports it, with the current rate the same as the fastest tier's, which
        // doesn't raise the slower tiers.
        let tiers = fee_tiers(&estimate([2_407_289_013, 69_315_967, 0], Some(48.1458)));
        assert_eq!(rates(&tiers), [48.15, 5.0, 5.0]);
    }

    #[test]
    fn test_fee_tiers_are_ordered_and_rounded_up() {
        // A slower tier's estimate above a faster one's raises the faster one.
        let tiers = fee_tiers(&estimate([400_000_000, 300_000_001, 600_000_000], None));
        assert_eq!(rates(&tiers), [12.0, 12.0, 12.0]);

        let tiers = fee_tiers(&estimate([300_000_001, 0, 0], None));
        assert_eq!(rates(&tiers), [6.01, 5.0, 5.0]);

        // A rate that's already a whole hundredth isn't rounded up past it.
        let tiers = fee_tiers(&estimate([402_500_000, 255_500_000, 0], None));
        assert_eq!(rates(&tiers), [8.05, 5.11, 5.0]);
    }

    #[test]
    fn test_fee_tiers_without_an_estimate() {
        let mut response = estimate([0, 0, 0], None);
        response.full_node_synced = Some(false);
        assert!(fee_tiers(&response).is_empty());

        let mut response = estimate([0, 0, 0], None);
        response.success = false;
        assert!(fee_tiers(&response).is_empty());

        let mut response = estimate([0, 0, 0], None);
        response.estimates.pop();
        assert!(fee_tiers(&response).is_empty());

        let mut response = estimate([0, 0, 0], None);
        response.target_times.reverse();
        assert!(fee_tiers(&response).is_empty());
    }

    #[test]
    fn test_fee_for_cost_rounds_up() {
        assert_eq!(fee_for_cost(0, 5.0), 0);
        assert_eq!(fee_for_cost(1_000, 5.0), 5_000);
        assert_eq!(fee_for_cost(3, 0.5), 2);
        assert_eq!(fee_for_cost(1_000, 0.0), 0);
    }
}
