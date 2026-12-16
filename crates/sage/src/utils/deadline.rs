use chia_wallet_sdk::prelude::*;

use crate::{OfferExpiration, Sage, unix_time};

/// The earliest absolute block height and time that spends assert they're included before,
/// with `ASSERT_BEFORE_HEIGHT_ABSOLUTE` and `ASSERT_BEFORE_SECONDS_ABSOLUTE`. This is how an
/// offer expires.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Deadline {
    pub height: Option<u32>,
    pub timestamp: Option<u64>,
}

impl Deadline {
    /// The earliest deadline asserted by any of the spends. A spend whose puzzle can't be run is
    /// skipped, since this only looks for deadlines, and whether the spends are valid is left to
    /// the peer they're submitted to.
    pub fn of_spends(coin_spends: &[CoinSpend]) -> Self {
        let mut allocator = Allocator::new();
        let mut deadline = Self::default();

        for coin_spend in coin_spends {
            let Ok(conditions) = spend_conditions(&mut allocator, coin_spend) else {
                continue;
            };

            for condition in &conditions {
                deadline.add(condition);
            }
        }

        deadline
    }

    /// A deadline at a Unix time, if there is one.
    pub fn at_timestamp(timestamp: Option<u64>) -> Self {
        Self {
            height: None,
            timestamp,
        }
    }

    /// Makes the deadline the earlier of itself and the one the condition asserts, if any.
    pub fn add(&mut self, condition: &Condition<NodePtr>) {
        match condition {
            Condition::AssertBeforeHeightAbsolute(cond) => {
                self.height = Some(self.height.map_or(cond.height, |h| h.min(cond.height)));
            }
            Condition::AssertBeforeSecondsAbsolute(cond) => {
                self.timestamp = Some(self.timestamp.map_or(cond.seconds, |t| t.min(cond.seconds)));
            }
            _ => {}
        }
    }

    /// Whether the deadline has passed at the time `now` (Unix seconds) and the peak height.
    ///
    /// A spend has to be in a block before its deadline, so the deadline has passed from the
    /// second and the height it names on. There's no leeway: the time is this computer's clock
    /// and the height is the highest peak of the connected peers, which is what the offer's
    /// status is worked out from as well, so an offer that's shown as expired is refused, and one
    /// that isn't is allowed. A height deadline is only known to have passed once there's a peak.
    pub fn has_passed(self, now: u64, peak_height: Option<u32>) -> bool {
        self.timestamp.is_some_and(|timestamp| now >= timestamp)
            || self
                .height
                .zip(peak_height)
                .is_some_and(|(height, peak_height)| peak_height >= height)
    }
}

impl From<&OfferExpiration> for Deadline {
    fn from(expiration: &OfferExpiration) -> Self {
        Self {
            height: expiration.expiration_height,
            timestamp: expiration.expiration_timestamp,
        }
    }
}

fn spend_conditions(
    allocator: &mut Allocator,
    coin_spend: &CoinSpend,
) -> Result<Vec<Condition<NodePtr>>, DriverError> {
    let puzzle = coin_spend.puzzle_reveal.to_clvm(allocator)?;
    let solution = coin_spend.solution.to_clvm(allocator)?;
    let output = run_puzzle(allocator, puzzle, solution)?;
    Ok(Vec::<Condition<NodePtr>>::from_clvm(allocator, output)?)
}

impl Sage {
    /// Whether the deadline has passed now, by this computer's clock and the peers' peak height.
    pub(crate) async fn deadline_has_passed(&self, deadline: Deadline) -> bool {
        if deadline == Deadline::default() {
            return false;
        }

        let peak_height = self
            .peer_state
            .lock()
            .await
            .peak()
            .map(|(height, _)| height);

        deadline.has_passed(unix_time(), peak_height)
    }
}

#[cfg(test)]
mod tests {
    use chia_wallet_sdk::clvm_traits::clvm_quote;

    use crate::Result;

    use super::*;

    fn deadline(height: Option<u32>, timestamp: Option<u64>) -> Deadline {
        Deadline { height, timestamp }
    }

    #[test]
    fn timestamp_deadline_passes_at_its_second() {
        let deadline = deadline(None, Some(1000));

        assert!(!deadline.has_passed(998, None));
        assert!(!deadline.has_passed(999, None));
        assert!(deadline.has_passed(1000, None));
        assert!(deadline.has_passed(1001, Some(5)));
    }

    #[test]
    fn height_deadline_passes_at_its_height() {
        let deadline = deadline(Some(100), None);

        assert!(!deadline.has_passed(u64::MAX, None));
        assert!(!deadline.has_passed(u64::MAX, Some(99)));
        assert!(deadline.has_passed(0, Some(100)));
        assert!(deadline.has_passed(0, Some(101)));
    }

    #[test]
    fn either_deadline_passing_is_enough() {
        let deadline = deadline(Some(100), Some(1000));

        assert!(!deadline.has_passed(999, Some(99)));
        assert!(deadline.has_passed(1000, Some(99)));
        assert!(deadline.has_passed(999, Some(100)));
    }

    #[test]
    fn no_deadline_never_passes() {
        assert!(!Deadline::default().has_passed(u64::MAX, Some(u32::MAX)));
    }

    #[test]
    fn earliest_deadline_of_the_spends_is_used() -> Result<()> {
        let mut ctx = SpendContext::new();

        let mut spend = |conditions: Conditions| -> Result<CoinSpend> {
            let puzzle = ctx.alloc(&clvm_quote!(conditions))?;
            let puzzle_reveal = ctx.serialize(&puzzle)?;
            let solution = ctx.serialize(&NodePtr::NIL)?;
            let coin = Coin::new(Bytes32::default(), ctx.tree_hash(puzzle).into(), 1);
            Ok(CoinSpend::new(coin, puzzle_reveal, solution))
        };

        let spends = vec![
            spend(
                Conditions::new()
                    .assert_before_seconds_absolute(2000)
                    .assert_before_height_absolute(50),
            )?,
            spend(Conditions::new().assert_before_seconds_absolute(1000))?,
            spend(Conditions::new().assert_before_height_absolute(70))?,
            spend(Conditions::new())?,
        ];

        assert_eq!(Deadline::of_spends(&spends), deadline(Some(50), Some(1000)));

        // A spend whose puzzle fails doesn't hide the others' deadlines.
        let failing = {
            let puzzle = ctx.alloc(&(8, ()))?;
            let puzzle_reveal = ctx.serialize(&puzzle)?;
            let solution = ctx.serialize(&NodePtr::NIL)?;
            let coin = Coin::new(Bytes32::default(), ctx.tree_hash(puzzle).into(), 1);
            CoinSpend::new(coin, puzzle_reveal, solution)
        };
        let mut with_failing = vec![failing];
        with_failing.extend(spends.iter().cloned());
        assert_eq!(
            Deadline::of_spends(&with_failing),
            deadline(Some(50), Some(1000))
        );
        assert_eq!(Deadline::of_spends(&spends[3..]), Deadline::default());

        Ok(())
    }
}
