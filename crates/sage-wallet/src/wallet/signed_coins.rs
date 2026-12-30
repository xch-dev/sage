use std::collections::{HashMap, HashSet};

use chia_wallet_sdk::{
    chia::{
        puzzle_types::{
            cat::{EverythingWithSignatureTailArgs, GenesisByCoinIdTailArgs},
            standard::{StandardArgs, StandardSolution},
        },
        sha2::Sha256,
    },
    clvm_traits::match_quote,
    clvm_utils::tree_hash,
    clvmr::SExp,
    prelude::*,
    types::{Mod, puzzles::P2DelegatedConditionsArgs},
};
use sage_database::NftUpdaterKind;

use crate::{
    CoinKind, Wallet, WalletError, check_usual_conditions, is_placeholder_spend, p2_spend,
};

/// How many times a transaction needs each signature, by the hash of what it's for.
pub(crate) type SignatureCounts = HashMap<Bytes32, usize>;

/// The coins of a transaction that need the wallet's signature.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct SignedCoins {
    /// The coins that nobody else can spend, so they can only be spent in the way that's signed.
    pub fixed: HashSet<Bytes32>,
    /// The same, except that the issuer of a token or whoever can recover a DID could spend the
    /// coins as well.
    pub shared: HashSet<Bytes32>,
    /// The coins with any other puzzle. It isn't known what's signed for these, or who else can
    /// spend them.
    pub open: HashSet<Bytes32>,
    /// The ones, of any kind, with a signature that isn't tied to the coin's ID.
    pub untied: HashSet<Bytes32>,
    /// What's needed from the wallet for all of them.
    signatures: SignatureCounts,
}

impl SignedCoins {
    pub fn is_empty(&self) -> bool {
        self.signatures.is_empty()
    }

    pub fn contains(&self, coin_id: &Bytes32) -> bool {
        [&self.fixed, &self.shared, &self.open]
            .iter()
            .any(|coin_ids| coin_ids.contains(coin_id))
    }

    fn coin_ids(&self) -> impl Iterator<Item = Bytes32> {
        [&self.fixed, &self.shared, &self.open]
            .into_iter()
            .flatten()
            .copied()
    }
}

impl Wallet {
    /// Finds the coins that need the wallet's signature, which is made with its derived keys or
    /// `master_pk`. This fails if a signature would let one of the wallet's own coins be spent in
    /// another way than the one that's in the transaction, if one of the coins is already spent, or
    /// if nodes could read any of the conditions differently.
    ///
    /// Whoever has the transaction can change anything that isn't signed. A signature for the
    /// standard puzzle covers its delegated puzzle but not the solution of that, so the delegated
    /// puzzle has to be a quoted list of conditions, and there can't be another signature that
    /// would work for a different one.
    pub async fn find_signed_coins(
        &self,
        coin_spends: &[CoinSpend],
        agg_sig_constants: &AggSigConstants,
        master_pk: Option<PublicKey>,
    ) -> Result<SignedCoins, WalletError> {
        let mut coin_ids = HashSet::new();
        let mut signed = SignedCoins::default();

        for coin_spend in coin_spends {
            if is_placeholder_spend(coin_spend) {
                continue;
            }

            let coin_id = coin_spend.coin.coin_id();

            if !coin_ids.insert(coin_id) {
                return Err(WalletError::RepeatedCoin(coin_id));
            }

            // This also checks that the puzzle is the coin's.
            let required = RequiredSignature::from_coin_spend(
                &mut Allocator::new(),
                coin_spend,
                agg_sig_constants,
            )?;

            let mut messages = HashSet::new();
            let mut is_signed = false;

            for required in required {
                let RequiredSignature::Bls(required) = required else {
                    continue;
                };

                let public_key = required.public_key;

                let is_own = Some(public_key) == master_pk
                    || self.db.derivation(public_key).await?.is_some();

                if !is_own {
                    continue;
                }

                is_signed = true;
                *signed
                    .signatures
                    .entry(signature_hash(&required))
                    .or_default() += 1;

                if required.domain_string != Some(agg_sig_constants.me()) {
                    signed.untied.insert(coin_id);
                    continue;
                }

                // The puzzles of the wallet's own coins only need this kind of signature, and what
                // it's for is always a hash.
                if let Ok(message) = Bytes32::try_from(required.raw_message.as_ref()) {
                    messages.insert((public_key, message));
                }
            }

            // Somebody else's spend can still be missing a signature that its puzzle checks. Nothing
            // relies on what can't be read.
            match check_usual_conditions(std::slice::from_ref(coin_spend)) {
                Err(WalletError::Clvm(_)) if !is_signed => {}
                result => result?,
            }

            if !is_signed {
                continue;
            }

            let kind = CoinKind::from_puzzle(&coin_spend.puzzle_reveal)?;
            let coins = if !is_fixed(coin_spend, &kind, &messages)? {
                &mut signed.open
            } else if kind.has_other_owner() {
                &mut signed.shared
            } else {
                &mut signed.fixed
            };
            coins.insert(coin_id);
        }

        // A coin that's already spent can't be a part of a valid transaction.
        let coin_ids: Vec<Bytes32> = signed.coin_ids().collect();
        let heights = self.db.coin_heights_by_ids(&coin_ids).await?;

        if let Some(&coin_id) = coin_ids.iter().find(|&coin_id| {
            heights
                .get(coin_id)
                .is_some_and(|heights| heights.spent_height.is_some())
        }) {
            return Err(WalletError::SpentCoin(coin_id));
        }

        check_signatures(&self.signed_transactions.lock().await, &signed.signatures)?;

        Ok(signed)
    }

    /// Remembers what a transaction needed signatures for, until the wallet is opened again.
    pub(crate) async fn remember_signatures(&self, signed: SignedCoins) -> Result<(), WalletError> {
        let SignedCoins { signatures, .. } = signed;
        let mut transactions = self.signed_transactions.lock().await;
        check_signatures(&transactions, &signatures)?;

        if !signatures.is_empty() && !transactions.contains(&signatures) {
            transactions.push(signatures);
        }

        Ok(())
    }
}

/// Checks that each transaction still needs a signature that isn't for any of the others. The
/// coins of a transaction have to be spent together because their signatures are added together,
/// but only if the others can't make up for a part of that.
fn check_signatures(
    transactions: &[SignatureCounts],
    signatures: &SignatureCounts,
) -> Result<(), WalletError> {
    if signatures.is_empty() || transactions.contains(signatures) {
        return Ok(());
    }

    let transactions = || transactions.iter().chain([signatures]);
    let mut uses: HashMap<Bytes32, usize> = HashMap::new();

    for &hash in transactions().flat_map(HashMap::keys) {
        *uses.entry(hash).or_default() += 1;
    }

    let is_allowed = transactions().all(|signatures| {
        signatures
            .iter()
            .any(|(hash, &count)| count == 1 && uses[hash] == 1)
    });

    if is_allowed {
        Ok(())
    } else {
        Err(WalletError::PartlySigned)
    }
}

fn signature_hash(required: &RequiredBlsSignature) -> Bytes32 {
    let mut hasher = Sha256::new();
    hasher.update(required.public_key.to_bytes());
    hasher.update(required.message());
    hasher.finalize().into()
}

/// Whether the coin has the puzzle of one of the wallet's keys, and the signature is for everything
/// that it does. Other puzzles can use the wallet's keys however they want.
fn is_fixed(
    coin_spend: &CoinSpend,
    kind: &CoinKind,
    messages: &HashSet<(PublicKey, Bytes32)>,
) -> Result<bool, WalletError> {
    let coin = coin_spend.coin;
    let mut allocator = Allocator::new();
    let puzzle = coin_spend.puzzle_reveal.to_clvm(&mut allocator)?;
    let puzzle = Puzzle::parse(&allocator, puzzle);
    let solution = coin_spend.solution.to_clvm(&mut allocator)?;

    // Only the puzzle that's used matters, and not others that are mentioned somewhere.
    let Ok(Some((puzzle, solution))) = p2_spend(&allocator, coin, puzzle, solution) else {
        return Ok(false);
    };

    let puzzle_hash = puzzle.curried_puzzle_hash();
    let mut public_keys = messages.iter().map(|&(public_key, _)| public_key);

    // What should be signed, and the conditions in it.
    let (signed, conditions) = if public_keys
        .clone()
        .any(|public_key| StandardArgs::curry_tree_hash(public_key) == puzzle_hash)
    {
        let Ok(solution) = StandardSolution::<NodePtr, NodePtr>::from_clvm(&allocator, solution)
        else {
            return Ok(false);
        };
        let quoted = <match_quote!(NodePtr)>::from_clvm(&allocator, solution.delegated_puzzle);
        (
            solution.delegated_puzzle,
            quoted.ok().map(|quoted| quoted.1),
        )
    } else if public_keys.any(|public_key| {
        P2DelegatedConditionsArgs::new(public_key).curry_tree_hash() == puzzle_hash
    }) {
        let Ok([conditions]) = <[NodePtr; 1]>::from_clvm(&allocator, solution) else {
            return Ok(false);
        };
        (conditions, Some(conditions))
    } else {
        return Ok(false);
    };

    let message = tree_hash(&allocator, signed).into();

    match conditions {
        Some(conditions)
            if messages.iter().all(|&(_, other)| other == message)
                && has_canonical_conditions(&allocator, conditions) =>
        {
            Ok(!runs_custom_program(&allocator, kind, conditions)?)
        }
        _ => Err(WalletError::UnfixedSpend(coin.coin_id())),
    }
}

/// Whether the conditions run a program that whoever made the token or NFT chose, which can add any
/// other conditions.
pub(crate) fn runs_custom_program(
    allocator: &Allocator,
    kind: &CoinKind,
    conditions: NodePtr,
) -> Result<bool, WalletError> {
    let conditions = Vec::<Condition<NodePtr>>::from_clvm(allocator, conditions)?;

    Ok(match kind {
        CoinKind::Cat { .. } => conditions.iter().any(|condition| {
            let Condition::RunCatTail(condition) = condition else {
                return false;
            };
            // These only check whether the amount of the token can change.
            let is_known = Puzzle::parse(allocator, condition.program)
                .as_curried()
                .is_some_and(|tail| {
                    if tail.mod_hash == GenesisByCoinIdTailArgs::mod_hash() {
                        GenesisByCoinIdTailArgs::from_clvm(allocator, tail.args).is_ok()
                    } else {
                        tail.mod_hash == EverythingWithSignatureTailArgs::mod_hash()
                            && EverythingWithSignatureTailArgs::from_clvm(allocator, tail.args)
                                .is_ok()
                    }
                });
            !is_known
        }),
        CoinKind::Nft { info, .. } => {
            NftUpdaterKind::from_puzzle_hash(info.metadata_updater_puzzle_hash)
                == NftUpdaterKind::Unknown
                && conditions.iter().any(|condition| {
                    matches!(
                        condition,
                        Condition::UpdateNftMetadata(_) | Condition::Other(_)
                    )
                })
        }
        _ => false,
    })
}

/// Whether the conditions do the same thing on chain as they seem to, which needs them to be written
/// in the usual way.
pub(crate) fn has_canonical_conditions(allocator: &Allocator, conditions: NodePtr) -> bool {
    let Ok(conditions) = Vec::<NodePtr>::from_clvm(allocator, conditions) else {
        return false;
    };

    conditions.into_iter().all(|condition| {
        let SExp::Pair(opcode, _) = allocator.sexp(condition) else {
            return false;
        };
        let SExp::Atom = allocator.sexp(opcode) else {
            return false;
        };
        let opcode = allocator.atom(opcode);
        let is_shortest = !matches!(opcode.as_ref(), [0 | 0xff, _, ..]);
        let is_create_coin = opcode.as_ref() == [51];

        is_shortest
            && (!is_create_coin
                || Condition::<NodePtr>::from_clvm(allocator, condition)
                    .is_ok_and(|condition| !matches!(condition, Condition::Other(_))))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_canonical_conditions() -> anyhow::Result<()> {
        let mut allocator = Allocator::new();
        let mut is_canonical = |opcode: &[u8], amount: i64| {
            let opcode = allocator.new_atom(opcode)?;
            let condition = (opcode, (Bytes32::default(), (amount, ())));
            let conditions = vec![condition].to_clvm(&mut allocator)?;
            anyhow::Ok(has_canonical_conditions(&allocator, conditions))
        };

        assert!(is_canonical(&[51], 1)?);
        assert!(is_canonical(&[1, 0], 1)?);
        assert!(!is_canonical(&[0, 51], 1)?);
        assert!(!is_canonical(&[0xff, 0xf6], 1)?);
        assert!(!is_canonical(&[51], -1)?);

        Ok(())
    }
}
