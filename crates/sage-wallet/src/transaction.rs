use chia_wallet_sdk::{
    clvm_utils::{TreeCache, tree_hash_cached},
    prelude::*,
};

use crate::{ChildKind, CoinKind, WalletError};

#[derive(Debug, Clone)]
pub struct Transaction {
    /// The sum of the transaction's `RESERVE_FEE` conditions.
    pub fee: u64,
    /// The fee the transaction actually pays: the value of the coins it spends minus the
    /// value of the coins it creates, which includes any value left over without a
    /// `RESERVE_FEE` condition. It's `None` when the transaction creates more than it spends,
    /// so isn't a complete transaction on its own (for example, one side of an offer).
    pub actual_fee: Option<u64>,
    pub inputs: Vec<TransactionInput>,
}

#[derive(Debug, Clone)]
pub struct TransactionInput {
    pub coin_spend: CoinSpend,
    pub kind: CoinKind,
    pub outputs: Vec<TransactionOutput>,
}

#[derive(Debug, Clone)]
pub struct TransactionOutput {
    pub coin: Coin,
    pub kind: ChildKind,
    /// Whether another transaction could count on the same payment, so it isn't certain who it's
    /// for.
    pub is_shared: bool,
}

impl Transaction {
    pub fn from_coin_spends(coin_spends: Vec<CoinSpend>) -> Result<Self, WalletError> {
        // TODO: Handle height and timestamp conditions.

        let mut inputs = Vec::new();
        let mut fee = 0u64;
        let mut spent = 0u64;
        let mut created = 0u64;

        for coin_spend in coin_spends {
            let mut outputs = Vec::new();

            let is_placeholder = is_placeholder_spend(&coin_spend);

            if !is_placeholder {
                spent = checked_add(spent, coin_spend.coin.amount)?;
            }

            for condition in run_conditions(&coin_spend.puzzle_reveal, &coin_spend.solution)? {
                match condition {
                    Condition::CreateCoin(create_coin) => {
                        let child_coin = Coin::new(
                            coin_spend.coin.coin_id(),
                            create_coin.puzzle_hash,
                            create_coin.amount,
                        );

                        if !is_placeholder {
                            created = checked_add(created, create_coin.amount)?;
                        }

                        outputs.push(TransactionOutput {
                            coin: child_coin,
                            kind: ChildKind::from_parent(
                                coin_spend.coin,
                                &coin_spend.puzzle_reveal,
                                &coin_spend.solution,
                                child_coin,
                            )?,
                            is_shared: false,
                        });
                    }
                    Condition::ReserveFee(cond) => {
                        fee = checked_add(fee, cond.amount)?;
                    }
                    _ => {}
                }
            }

            let kind = CoinKind::from_puzzle(&coin_spend.puzzle_reveal)?;

            inputs.push(TransactionInput {
                coin_spend,
                kind,
                outputs,
            });
        }

        Ok(Self {
            fee,
            actual_fee: spent.checked_sub(created),
            inputs,
        })
    }
}

/// Whether this is a placeholder rather than a spend of a real coin: a coin with no parent,
/// such as one of an offer's requested payments. Placeholders aren't signed, and the value
/// they create isn't part of the transaction's fee.
pub fn is_placeholder_spend(coin_spend: &CoinSpend) -> bool {
    coin_spend.coin.parent_coin_info == Bytes32::default()
}

fn checked_add(total: u64, amount: u64) -> Result<u64, WalletError> {
    total.checked_add(amount).ok_or(WalletError::AmountOverflow)
}

pub(crate) fn run_conditions(
    puzzle_reveal: &Program,
    solution: &Program,
) -> Result<Conditions, WalletError> {
    let mut allocator = Allocator::new();

    let puzzle = puzzle_reveal.to_clvm(&mut allocator)?;
    let solution = solution.to_clvm(&mut allocator)?;
    let output = run_puzzle(&mut allocator, puzzle, solution)?;
    let conditions = Conditions::<NodePtr>::from_clvm(&allocator, output)?;

    Ok(conditions)
}

/// Makes sure that the conditions of a transaction are known, and written the usual way. That way,
/// they mean the same to nodes as they do to Sage.
pub fn check_usual_conditions(coin_spends: &[CoinSpend]) -> Result<(), WalletError> {
    for coin_spend in coin_spends {
        // The payments that an offer asks for aren't always a valid spend.
        if !is_placeholder_spend(coin_spend) && run_usual_conditions(coin_spend)?.is_none() {
            return Err(WalletError::UnusualCondition(coin_spend.coin.coin_id()));
        }
    }

    Ok(())
}

/// What a spend does, or nothing if any of its conditions aren't known to nodes, or aren't written
/// the usual way.
pub(crate) fn run_usual_conditions(
    coin_spend: &CoinSpend,
) -> Result<Option<Vec<Condition>>, WalletError> {
    let mut allocator = Allocator::new();
    let puzzle = coin_spend.puzzle_reveal.to_clvm(&mut allocator)?;
    let solution = coin_spend.solution.to_clvm(&mut allocator)?;
    let output = run_puzzle(&mut allocator, puzzle, solution)?;
    let conditions = usual_conditions(&mut allocator, output)?;

    // Only the puzzles of tokens and singletons use these, and they don't end up on chain. What
    // comes after a soft fork's cost could be used for something later.
    Ok(conditions.filter(|conditions| {
        !conditions.iter().any(|condition| {
            matches!(
                condition,
                Condition::Softfork(_)
                    | Condition::TransferNft(_)
                    | Condition::RunCatTail(_)
                    | Condition::MeltSingleton(_)
                    | Condition::UpdateNftMetadata(_)
                    | Condition::UpdateDatastoreMerkleRoot(_)
            )
        })
    }))
}

/// Reads a list of conditions, or nothing if any of them aren't known, or aren't written the usual
/// way. Sage could read those differently than a node does.
pub(crate) fn usual_conditions(
    allocator: &mut Allocator,
    output: NodePtr,
) -> Result<Option<Vec<Condition>>, WalletError> {
    let Ok(conditions) = Vec::<Condition>::from_clvm(allocator, output) else {
        return Ok(None);
    };
    let rewritten = conditions.to_clvm(allocator)?;

    // What a puzzle returns can share its parts, so that it's huge once it's written out.
    let mut cache = TreeCache::default();

    let is_usual = !conditions
        .iter()
        .any(|condition| matches!(condition, Condition::Other(_)))
        && tree_hash_cached(allocator, rewritten, &mut cache)
            == tree_hash_cached(allocator, output, &mut cache);

    Ok(is_usual.then_some(conditions))
}

#[cfg(test)]
mod tests {
    use chia_wallet_sdk::clvm_traits::{clvm_list, clvm_quote};

    use crate::quoted_spend;

    use super::*;

    fn spend(parent_coin_info: Bytes32, amount: u64, conditions: Conditions) -> CoinSpend {
        quoted_spend(parent_coin_info, amount, conditions).unwrap()
    }

    fn parent() -> Bytes32 {
        Bytes32::new([1; 32])
    }

    fn fees(coin_spends: Vec<CoinSpend>) -> (u64, Option<u64>) {
        let transaction = Transaction::from_coin_spends(coin_spends).unwrap();
        (transaction.fee, transaction.actual_fee)
    }

    #[test]
    fn test_declared_fee() {
        let conditions = Conditions::new()
            .create_coin(Bytes32::default(), 900, Memos::None)
            .reserve_fee(100);

        assert_eq!(
            fees(vec![spend(parent(), 1000, conditions)]),
            (100, Some(100))
        );
    }

    #[test]
    fn test_undeclared_fee() {
        let conditions = Conditions::new().create_coin(Bytes32::default(), 400, Memos::None);
        assert_eq!(
            fees(vec![spend(parent(), 1000, conditions)]),
            (0, Some(600))
        );

        let conditions = Conditions::new()
            .create_coin(Bytes32::default(), 400, Memos::None)
            .reserve_fee(100);
        assert_eq!(
            fees(vec![spend(parent(), 1000, conditions)]),
            (100, Some(600))
        );

        // A coin that creates nothing leaves its whole value as a fee.
        assert_eq!(
            fees(vec![spend(parent(), 1000, Conditions::new())]),
            (0, Some(1000))
        );
    }

    #[test]
    fn test_fee_across_spends() {
        // The second coin creates more than its own value, using what the first leaves over.
        let first = spend(parent(), 1000, Conditions::new());
        let second = spend(
            Bytes32::new([2; 32]),
            100,
            Conditions::new().create_coin(Bytes32::default(), 1050, Memos::None),
        );

        assert_eq!(fees(vec![first, second]), (0, Some(50)));
    }

    #[test]
    fn test_ephemeral_coins_cancel_out() {
        // The second coin is created by the first and spent in the same transaction.
        let first = spend(
            parent(),
            1000,
            Conditions::new().create_coin(Bytes32::default(), 1000, Memos::None),
        );
        let second = spend(
            first.coin.coin_id(),
            1000,
            Conditions::new()
                .create_coin(Bytes32::default(), 990, Memos::None)
                .reserve_fee(10),
        );

        assert_eq!(fees(vec![first, second]), (10, Some(10)));
    }

    #[test]
    fn test_incomplete_transaction() {
        // Creates more than it spends, so the rest must come from spends that aren't here.
        let conditions = Conditions::new()
            .create_coin(Bytes32::default(), 2000, Memos::None)
            .reserve_fee(100);

        assert_eq!(fees(vec![spend(parent(), 1000, conditions)]), (100, None));
    }

    #[test]
    fn test_placeholder_spends_are_ignored() {
        // Like an offer's requested payments: a coin with no parent that "creates" a payment.
        let placeholder = spend(
            Bytes32::default(),
            0,
            Conditions::new().create_coin(Bytes32::default(), 5000, Memos::None),
        );
        let offered = spend(
            parent(),
            1000,
            Conditions::new().create_coin(Bytes32::default(), 1000, Memos::None),
        );

        assert_eq!(fees(vec![placeholder, offered]), (0, Some(0)));
    }

    #[test]
    fn test_overflow() {
        let conditions = Conditions::new().reserve_fee(u64::MAX).reserve_fee(1);
        assert!(matches!(
            Transaction::from_coin_spends(vec![spend(parent(), 1000, conditions)]),
            Err(WalletError::AmountOverflow)
        ));

        let conditions = Conditions::new()
            .create_coin(Bytes32::default(), u64::MAX, Memos::None)
            .create_coin(Bytes32::new([3; 32]), 1, Memos::None);
        assert!(matches!(
            Transaction::from_coin_spends(vec![spend(parent(), 1000, conditions)]),
            Err(WalletError::AmountOverflow)
        ));

        let first = spend(parent(), u64::MAX, Conditions::new());
        let second = spend(Bytes32::new([2; 32]), 1, Conditions::new());
        assert!(matches!(
            Transaction::from_coin_spends(vec![first, second]),
            Err(WalletError::AmountOverflow)
        ));
    }

    fn usual(condition: impl ToClvm<Allocator>) -> anyhow::Result<bool> {
        usual_output([condition])
    }

    fn usual_output(output: impl ToClvm<Allocator>) -> anyhow::Result<bool> {
        let mut ctx = SpendContext::new();
        let puzzle = ctx.alloc(&clvm_quote!(output))?;
        let coin = Coin::new(parent(), ctx.tree_hash(puzzle).into(), 1000);
        ctx.spend(coin, Spend::new(puzzle, NodePtr::NIL))?;
        let result = check_usual_conditions(&ctx.take());
        assert!(matches!(
            result,
            Ok(()) | Err(WalletError::UnusualCondition(_))
        ));
        Ok(result.is_ok())
    }

    #[test]
    fn test_usual_conditions() -> anyhow::Result<()> {
        let hash = parent();

        // Memos can have any shape.
        assert!(usual(clvm_list!(51, hash, 1000))?);
        assert!(usual(clvm_list!(51, hash, 0, ()))?);
        assert!(usual(clvm_list!(51, hash, u64::MAX, "memo"))?);
        assert!(usual(clvm_list!(51, hash, 128, (hash, ("memo", (1, 2)))))?);
        assert!(usual(clvm_list!(51, hash, 1, clvm_list!(hash, "memo")))?);
        assert!(usual(clvm_list!(60, ()))?);
        assert!(usual(clvm_list!(67, 23, "message", hash))?);
        assert!(usual(clvm_list!(76))?);
        assert!(usual(clvm_list!(80, 0))?);
        assert!(usual(clvm_list!(
            1,
            clvm_list!(Bytes::new(vec![0, 51])),
            5
        ))?);
        assert!(usual((1, 5))?);

        Ok(())
    }

    /// None of these are something that Sage would write.
    #[test]
    fn test_unusual_conditions() -> anyhow::Result<()> {
        let hash = parent();
        let atom = |bytes: &[u8]| Bytes::new(bytes.to_vec());

        // Padded opcode
        assert!(!usual((atom(&[0, 51]), clvm_list!(hash, 1000)))?);
        // Negative opcode
        assert!(!usual((atom(&[0xff, 0xf6]), clvm_list!((), (), ())))?);
        // Unknown opcode
        assert!(!usual((99, ()))?);
        // Long opcode
        assert!(!usual((256, ()))?);
        // Padded amount
        assert!(!usual((51, (hash, (atom(&[0, 1]), ()))))?);
        // Zero amount
        assert!(!usual((51, (hash, (atom(&[0]), ()))))?);
        // Negative amount
        assert!(!usual((51, clvm_list!(hash, -1)))?);
        // Extra argument
        assert!(!usual((51, clvm_list!(hash, 1000, (), 1)))?);
        // Unterminated
        assert!(!usual((51, (hash, (1000, 1))))?);
        // Unterminated message
        assert!(!usual((67, (23, ("message", (hash, 1)))))?);
        // Unterminated without arguments
        assert!(!usual((76, 1))?);
        // Negative time
        assert!(!usual((81, clvm_list!(-1)))?);
        // Softfork
        assert!(!usual((90, clvm_list!(1, 51)))?);
        // Nft transfer
        assert!(!usual((-10, clvm_list!((), (), ())))?);
        // Melt
        assert!(!usual((51, clvm_list!((), -113)))?);
        // Token rules
        assert!(!usual((51, clvm_list!((), -113, 1, ())))?);

        Ok(())
    }

    #[test]
    fn test_unterminated_list_of_conditions() -> anyhow::Result<()> {
        assert!(!usual_output((clvm_list!(1), 1))?);
        assert!(usual_output((clvm_list!(1), ()))?);
        Ok(())
    }
}
