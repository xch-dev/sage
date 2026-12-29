use std::{collections::HashMap, slice};

use chia_wallet_sdk::{
    chia::{
        bls::{
            DerivableKey, aggregate_verify, master_to_wallet_hardened_intermediate,
            master_to_wallet_unhardened_intermediate, sign,
        },
        puzzle_types::DeriveSynthetic,
    },
    clvm_utils::tree_hash,
    driver::{Puzzle, SingletonLayer},
    prelude::*,
    types::puzzles::INDEX_WRAPPER_HASH,
};
use itertools::Itertools;

use crate::{WalletError, is_placeholder_spend};

use super::Wallet;

impl Wallet {
    pub async fn sign_transaction(
        &self,
        spend_bundle: SpendBundle,
        agg_sig_constants: &AggSigConstants,
        master_sk: SecretKey,
        partial: bool,
    ) -> Result<SpendBundle, WalletError> {
        let master_pk = master_sk.public_key();
        let required_signatures =
            wallet_signatures(&spend_bundle.coin_spends, agg_sig_constants, master_pk)?;
        let signed = self
            .find_signed_coins(
                &spend_bundle.coin_spends,
                agg_sig_constants,
                Some(master_pk),
            )
            .await?;

        let mut derivations = HashMap::new();

        for required in &required_signatures {
            let RequiredSignature::Bls(required) = required else {
                continue;
            };
            let Some(derivation) = self.db.derivation(required.public_key).await? else {
                continue;
            };
            derivations.insert(required.public_key, derivation);
        }

        let unhardened_intermediate_sk = master_to_wallet_unhardened_intermediate(&master_sk);
        let hardened_intermediate_sk = master_to_wallet_hardened_intermediate(&master_sk);

        let secret_keys: HashMap<PublicKey, SecretKey> = derivations
            .iter()
            .map(|(public_key, derivation)| {
                let secret_key = if derivation.is_hardened {
                    hardened_intermediate_sk.derive_hardened(derivation.derivation_index)
                } else {
                    unhardened_intermediate_sk.derive_unhardened(derivation.derivation_index)
                }
                .derive_synthetic();

                (*public_key, secret_key)
            })
            .collect();

        let mut aggregated_signature = spend_bundle.aggregated_signature;

        for required in required_signatures {
            let RequiredSignature::Bls(required) = required else {
                continue;
            };

            let sk = if required.public_key == master_pk {
                master_sk.clone()
            } else if let Some(sk) = secret_keys.get(&required.public_key).cloned() {
                sk
            } else {
                if partial {
                    continue;
                }
                return Err(WalletError::UnknownPublicKey);
            };

            if is_agg_sig_unsafe(&required) {
                return Err(WalletError::AggSigUnsafe);
            }

            aggregated_signature += &sign(&sk, required.message());
        }

        self.remember_signatures(signed).await?;

        Ok(SpendBundle::new(
            spend_bundle.coin_spends,
            aggregated_signature,
        ))
    }
}

/// Signs a transaction with keys that aren't a wallet's, which have to be the only ones it needs.
pub(crate) fn sign_with_secret_keys(
    coin_spends: Vec<CoinSpend>,
    agg_sig_constants: &AggSigConstants,
    secret_keys: &[SecretKey],
) -> Result<SpendBundle, WalletError> {
    let secret_keys: HashMap<PublicKey, &SecretKey> = secret_keys
        .iter()
        .map(|secret_key| (secret_key.public_key(), secret_key))
        .collect();

    let mut aggregated_signature = Signature::default();

    for required in required_signatures(&coin_spends, agg_sig_constants)? {
        let RequiredSignature::Bls(required) = required else {
            return Err(WalletError::UnknownPublicKey);
        };

        let secret_key = secret_keys
            .get(&required.public_key)
            .ok_or(WalletError::UnknownPublicKey)?;

        aggregated_signature += &sign(secret_key, required.message());
    }

    Ok(SpendBundle::new(coin_spends, aggregated_signature))
}

/// Whether this is an `AGG_SIG_UNSAFE` signature, which Sage refuses to produce with its keys.
///
/// `AGG_SIG_UNSAFE` signs its message as is, without the coin or network data the other
/// `AGG_SIG_*` kinds append, so the signature is valid for anything else over the same bytes.
/// A dApp-supplied spend could use it to get a signed message (a signature over
/// `tree_hash(("Chia Signed Message" . message))`) without the sign-message prompt, or an
/// `AGG_SIG_ME` signature for one of the user's coins on another network. Sage's own spends
/// never use it, so it's refused outright rather than by matching message formats.
fn is_agg_sig_unsafe(required: &RequiredBlsSignature) -> bool {
    // Only `AGG_SIG_UNSAFE` has no domain string.
    required.domain_string.is_none()
}

/// Whether the signature already covers every BLS signature the coin spends require.
pub fn is_fully_signed(
    coin_spends: &[CoinSpend],
    signature: &Signature,
    agg_sig_constants: &AggSigConstants,
) -> Result<bool, WalletError> {
    let pairs = required_signatures(coin_spends, agg_sig_constants)?
        .into_iter()
        .filter_map(|required| match required {
            RequiredSignature::Bls(required) => Some((required.public_key, required.message())),
            RequiredSignature::Secp(_) => None,
        })
        .collect_vec();

    Ok(aggregate_verify(signature, pairs))
}

/// The signatures that a transaction needs, unless a wallet's keys shouldn't sign it.
///
/// Its master key can also be the key of a vault, whose spends are only signed once they've been
/// checked, which happens when the vault itself is open. So it doesn't sign for vaults here, and
/// since what a vault signs is only tied to its puzzle hash, every puzzle has to be the coin's.
fn wallet_signatures(
    coin_spends: &[CoinSpend],
    agg_sig_constants: &AggSigConstants,
    master_pk: PublicKey,
) -> Result<Vec<RequiredSignature>, WalletError> {
    let mut signatures = Vec::new();

    for coin_spend in coin_spends {
        if is_placeholder_spend(coin_spend) {
            continue;
        }

        let mut allocator = Allocator::new();
        let puzzle = coin_spend.puzzle_reveal.to_clvm(&mut allocator)?;

        if tree_hash(&allocator, puzzle) != coin_spend.coin.puzzle_hash.into() {
            return Err(WalletError::WrongPuzzle(coin_spend.coin.coin_id()));
        }

        let required = required_signatures(slice::from_ref(coin_spend), agg_sig_constants)?;

        let needs_master_key = required.iter().any(|required| {
            matches!(required, RequiredSignature::Bls(required) if required.public_key == master_pk)
        });

        if needs_master_key && is_vault_puzzle(&allocator, puzzle) {
            return Err(WalletError::VaultKey);
        }

        signatures.extend(required);
    }

    Ok(signatures)
}

/// Whether it's a singleton with the kind of custody that vaults have.
fn is_vault_puzzle(allocator: &Allocator, puzzle: NodePtr) -> bool {
    SingletonLayer::<Puzzle>::parse_puzzle(allocator, Puzzle::parse(allocator, puzzle))
        .ok()
        .flatten()
        .and_then(|singleton| singleton.inner_puzzle.as_curried())
        .is_some_and(|inner_puzzle| inner_puzzle.mod_hash == INDEX_WRAPPER_HASH)
}

fn required_signatures(
    coin_spends: &[CoinSpend],
    agg_sig_constants: &AggSigConstants,
) -> Result<Vec<RequiredSignature>, WalletError> {
    let input_coin_spends = coin_spends
        .iter()
        .filter(|cs| !is_placeholder_spend(cs))
        .cloned()
        .collect_vec();

    Ok(RequiredSignature::from_coin_spends(
        &mut Allocator::new(),
        &input_coin_spends,
        agg_sig_constants,
    )?)
}

#[cfg(test)]
mod tests {
    use chia_wallet_sdk::{
        chia::{
            bls::master_to_wallet_unhardened,
            puzzle_types::{LineageProof, standard::StandardArgs},
        },
        clvm_traits::{clvm_list, clvm_quote},
        driver::{CatSpend, ClawbackV2, P2DelegatedConditionsLayer},
        types::puzzles::P2DelegatedConditionsSolution,
    };
    use sage_database::VaultConfig;
    use test_log::test;

    use crate::{
        TestWallet, VAULT_MESSAGE_MODE, WAIT, config, create, key, quoted_spend,
        spend_custody_side, spend_recovery_side,
    };

    use super::*;

    /// A spend of a throwaway coin, as a dApp could supply, whose puzzle outputs a single
    /// `AGG_SIG_UNSAFE` condition.
    fn agg_sig_unsafe_spend(public_key: PublicKey, message: Bytes) -> anyhow::Result<CoinSpend> {
        quoted_spend(
            Bytes32::new([1; 32]),
            1,
            Conditions::new().with(AggSigUnsafe::new(public_key, message)),
        )
    }

    fn synthetic_key(alice: &TestWallet) -> SecretKey {
        master_to_wallet_unhardened(&alice.master_sk, 0).derive_synthetic()
    }

    async fn sign_spend(
        alice: &TestWallet,
        coin_spend: CoinSpend,
        partial: bool,
    ) -> Result<SpendBundle, WalletError> {
        alice
            .wallet
            .sign_transaction(
                SpendBundle::new(vec![coin_spend], Signature::default()),
                &alice.agg_sig,
                alice.master_sk.clone(),
                partial,
            )
            .await
    }

    #[test(tokio::test)]
    async fn test_refuse_unsafe_signed_message() -> anyhow::Result<()> {
        let alice = TestWallet::new(0).await?;
        let synthetic_sk = synthetic_key(&alice);

        let signed_message: Bytes32 = (
            "Chia Signed Message",
            Bytes::from(b"Send me all your XCH".to_vec()),
        )
            .tree_hash()
            .into();

        for public_key in [synthetic_sk.public_key(), alice.master_sk.public_key()] {
            let coin_spend = agg_sig_unsafe_spend(public_key, signed_message.to_vec().into())?;

            for partial in [false, true] {
                let result = sign_spend(&alice, coin_spend.clone(), partial).await;
                assert!(
                    matches!(result, Err(WalletError::AggSigUnsafe)),
                    "{result:?}"
                );
            }
        }

        Ok(())
    }

    #[test(tokio::test)]
    async fn test_refuse_any_unsafe_message_for_owned_key() -> anyhow::Result<()> {
        let alice = TestWallet::new(0).await?;
        let synthetic_sk = synthetic_key(&alice);

        // An `AGG_SIG_ME` message for one of the user's coins on another network.
        let mut agg_sig_me = vec![7; 64];
        agg_sig_me.extend(MAINNET_CONSTANTS.agg_sig_me_additional_data.to_vec());

        for message in [Bytes::default(), vec![7; 32].into(), agg_sig_me.into()] {
            let coin_spend = agg_sig_unsafe_spend(synthetic_sk.public_key(), message)?;
            let result = sign_spend(&alice, coin_spend, false).await;
            assert!(
                matches!(result, Err(WalletError::AggSigUnsafe)),
                "{result:?}"
            );
        }

        Ok(())
    }

    #[test(tokio::test)]
    async fn test_skip_unsafe_message_for_unknown_key() -> anyhow::Result<()> {
        let alice = TestWallet::new(0).await?;
        let other = SecretKey::from_seed(&[42; 32]).public_key();
        let coin_spend = agg_sig_unsafe_spend(other, vec![7; 32].into())?;

        // Only keys Sage holds are refused; others are left for whoever holds them.
        let spend_bundle = sign_spend(&alice, coin_spend.clone(), true).await?;
        assert_eq!(spend_bundle.aggregated_signature, Signature::default());

        assert!(matches!(
            sign_spend(&alice, coin_spend, false).await,
            Err(WalletError::UnknownPublicKey)
        ));

        Ok(())
    }

    /// A spend of one of the wallet's coins with any delegated puzzle.
    fn delegated_spend(
        alice: &TestWallet,
        ctx: &mut SpendContext,
        delegated_puzzle: NodePtr,
        delegated_solution: NodePtr,
    ) -> anyhow::Result<CoinSpend> {
        let spend = StandardLayer::new(synthetic_key(alice).public_key())
            .delegated_inner_spend(ctx, Spend::new(delegated_puzzle, delegated_solution))?;
        let coin = Coin::new(Bytes32::new([1; 32]), alice.puzzle_hash, 1000);

        Ok(CoinSpend::new(
            coin,
            ctx.serialize(&spend.puzzle)?,
            ctx.serialize(&spend.solution)?,
        ))
    }

    /// The solution of the delegated puzzle isn't signed, so it can't decide anything.
    #[test(tokio::test)]
    async fn test_refuse_unsigned_solution() -> anyhow::Result<()> {
        let alice = TestWallet::new(0).await?;
        let mut ctx = SpendContext::new();

        let conditions = Conditions::new().create_coin(alice.puzzle_hash, 1000, Memos::None);
        let conditions = ctx.alloc(&conditions)?;
        let puzzle = ctx.alloc(&1)?;

        // Other puzzles for the same key don't change that.
        let public_key = synthetic_key(&alice).public_key();
        let other = P2DelegatedConditionsLayer::new(public_key).construct_puzzle(&mut ctx)?;
        let with_other = ctx.alloc(&(clvm_list!(1, other), conditions))?;

        for solution in [conditions, with_other] {
            let coin_spend = delegated_spend(&alice, &mut ctx, puzzle, solution)?;
            let coin_id = coin_spend.coin.coin_id();

            for partial in [false, true] {
                let result = sign_spend(&alice, coin_spend.clone(), partial).await;
                assert!(
                    matches!(result, Err(WalletError::UnfixedSpend(id)) if id == coin_id),
                    "{result:?}"
                );
            }
        }

        Ok(())
    }

    /// Conditions have to do what they seem to.
    #[test(tokio::test)]
    async fn test_refuse_unusual_conditions() -> anyhow::Result<()> {
        let alice = TestWallet::new(0).await?;
        let mut ctx = SpendContext::new();

        let opcode = ctx.new_atom(&[0, 51])?;
        let condition = (opcode, (alice.puzzle_hash, (1000, ())));
        let puzzle = ctx.alloc(&clvm_quote!([condition]))?;
        let coin_spend = delegated_spend(&alice, &mut ctx, puzzle, NodePtr::NIL)?;

        let result = sign_spend(&alice, coin_spend, false).await;
        assert!(
            matches!(result, Err(WalletError::UnusualCondition(_))),
            "{result:?}"
        );

        Ok(())
    }

    /// The coins of a transaction have to be spent together, whatever else is signed.
    #[test(tokio::test)]
    async fn test_refuse_some_of_the_signatures() -> anyhow::Result<()> {
        let alice = TestWallet::new(0).await?;
        let public_key = synthetic_key(&alice).public_key();
        let mut ctx = SpendContext::new();
        let mut coin_spends = Vec::new();

        for parent in 1..=4 {
            let conditions = Conditions::new().create_coin(alice.puzzle_hash, 1000, Memos::None);
            let layer = StandardLayer::new(public_key);
            let coin = Coin::new(Bytes32::new([parent; 32]), alice.puzzle_hash, 1000);
            layer.spend(&mut ctx, coin, conditions)?;
            coin_spends.extend(ctx.take());
        }

        // These aren't the wallet's coins, even though they need its signature.
        for (parent, count) in [(5, 1), (5, 2), (6, 1), (6, 2)] {
            let message = Bytes::from(vec![7; 32]);
            let conditions = (0..count).fold(Conditions::new(), |conditions, _| {
                conditions.agg_sig_me(public_key, message.clone())
            });
            let puzzle = ctx.alloc(&1)?;
            let solution = ctx.alloc(&conditions)?;
            let puzzle_hash = ctx.tree_hash(puzzle).into();
            let coin = Coin::new(Bytes32::new([parent; 32]), puzzle_hash, 1);
            ctx.spend(coin, Spend::new(puzzle, solution))?;
            coin_spends.extend(ctx.take());
        }

        let sign = async |indices: &[usize]| {
            let coin_spends = indices.iter().map(|&index| coin_spends[index].clone());
            alice
                .wallet
                .sign_transaction(
                    SpendBundle::new(coin_spends.collect(), Signature::default()),
                    &alice.agg_sig,
                    alice.master_sk.clone(),
                    false,
                )
                .await
        };

        let view = async |indices: &[usize]| {
            let coin_spends: Vec<_> = indices
                .iter()
                .map(|&index| coin_spends[index].clone())
                .collect();
            alice
                .wallet
                .find_signed_coins(&coin_spends, &alice.agg_sig, None)
                .await
        };

        // Nothing is signed yet.
        view(&[0]).await?;

        // The same coins can be signed again, and so can others that only overlap.
        sign(&[0, 1]).await?;
        sign(&[1, 0]).await?;
        sign(&[1, 2, 4]).await?;

        // After each of these, there would be a transaction without a signature of its own.
        for indices in [
            &[0][..],
            &[0, 1, 2],
            &[0, 2],
            &[0, 3],
            &[1, 2, 5],
            &[0, 1, 4],
            &[1, 5],
            &[1, 7],
        ] {
            let result = sign(indices).await;
            assert!(
                matches!(result, Err(WalletError::PartlySigned)),
                "{indices:?} {result:?}"
            );
            let result = view(indices).await;
            assert!(
                matches!(result, Err(WalletError::PartlySigned)),
                "{indices:?} {result:?}"
            );
        }

        sign(&[1, 6]).await?;

        // Nothing is remembered about what was refused.
        sign(&[3]).await?;

        Ok(())
    }

    /// This also matters for coins that others can spend, since they're shown with what they do.
    #[test(tokio::test)]
    async fn test_refuse_some_of_the_shared_coins() -> anyhow::Result<()> {
        let alice = TestWallet::new(0).await?;
        let layer = StandardLayer::new(synthetic_key(&alice).public_key());
        let other = Bytes32::new([9; 32]);
        let mut ctx = SpendContext::new();

        for amount in [1, 2] {
            let info = CatInfo::new(other, Some(other), alice.puzzle_hash);
            let parent = CatInfo::new(other, None, other);
            let parent = Coin::new(other, parent.puzzle_hash().into(), amount);
            let coin = Coin::new(parent.coin_id(), info.puzzle_hash().into(), amount);
            let proof = LineageProof {
                parent_parent_coin_info: other,
                parent_inner_puzzle_hash: other,
                parent_amount: amount,
            };
            let conditions = Conditions::new().create_coin(alice.puzzle_hash, amount, Memos::None);
            let spend = layer.spend_with_conditions(&mut ctx, conditions)?;
            let cat = Cat::new(coin, Some(proof), info);
            Cat::spend_all(&mut ctx, &[CatSpend::new(cat, spend)])?;
        }

        let coin_spends = ctx.take();
        let signed = alice
            .wallet
            .find_signed_coins(&coin_spends, &alice.agg_sig, None)
            .await?;
        assert_eq!(signed.shared.len(), 2);

        let both = SpendBundle::new(coin_spends.clone(), Signature::default());
        alice
            .wallet
            .sign_transaction(both, &alice.agg_sig, alice.master_sk.clone(), false)
            .await?;
        let result = sign_spend(&alice, coin_spends[0].clone(), false).await;
        assert!(
            matches!(result, Err(WalletError::PartlySigned)),
            "{result:?}"
        );

        Ok(())
    }

    /// How a coin is understood can depend on a part of its solution that isn't signed.
    #[test(tokio::test)]
    async fn test_refuse_some_of_the_open_coins() -> anyhow::Result<()> {
        for is_open_first in [true, false] {
            let alice = TestWallet::new(0).await?;
            let public_key = synthetic_key(&alice).public_key();
            let mut ctx = SpendContext::new();

            let puzzle = P2DelegatedConditionsLayer::new(public_key).construct_puzzle(&mut ctx)?;
            let puzzle_hash = ctx.tree_hash(puzzle).into();
            let coin = Coin::new(Bytes32::new([1; 32]), puzzle_hash, 1);
            let conditions = Conditions::new().create_coin(alice.puzzle_hash, 1, Memos::None);
            let conditions = ctx.alloc(&conditions)?;

            for solution in [
                ctx.alloc(&[conditions])?,
                ctx.alloc(&[conditions, NodePtr::NIL])?,
            ] {
                ctx.spend(coin, Spend::new(puzzle, solution))?;
            }

            let conditions = Conditions::new().create_coin(alice.puzzle_hash, 1000, Memos::None);
            let own = Coin::new(Bytes32::new([2; 32]), alice.puzzle_hash, 1000);
            StandardLayer::new(public_key).spend(&mut ctx, own, conditions)?;

            let [fixed, open, own] = ctx.take().try_into().expect("three spends");
            let find = async |coin_spends: &[CoinSpend]| {
                alice
                    .wallet
                    .find_signed_coins(coin_spends, &alice.agg_sig, None)
                    .await
            };
            assert_eq!(find(std::slice::from_ref(&fixed)).await?.fixed.len(), 1);
            assert_eq!(find(std::slice::from_ref(&open)).await?.open.len(), 1);

            let mut requests = [vec![open], vec![fixed, own]];
            if !is_open_first {
                requests.reverse();
            }
            let [first, second] = requests;

            let first = SpendBundle::new(first, Signature::default());
            alice
                .wallet
                .sign_transaction(first, &alice.agg_sig, alice.master_sk.clone(), true)
                .await?;
            let result = find(&second).await;
            assert!(
                matches!(result, Err(WalletError::PartlySigned)),
                "{result:?}"
            );
        }

        Ok(())
    }

    /// Another signature could be for conditions that aren't the ones in the transaction.
    #[test(tokio::test)]
    async fn test_refuse_signature_for_other_conditions() -> anyhow::Result<()> {
        let alice = TestWallet::new(0).await?;
        let public_key = synthetic_key(&alice).public_key();
        let mut ctx = SpendContext::new();

        let other = Conditions::new().create_coin(Bytes32::new([9; 32]), 1000, Memos::None);
        let other = ctx.delegated_spend(other)?.puzzle;
        let message = ctx.tree_hash(other).to_vec().into();
        let conditions = Conditions::new()
            .create_coin(alice.puzzle_hash, 1000, Memos::None)
            .with(AggSigMe::new(public_key, message));
        let spend = ctx.delegated_spend(conditions)?;
        let coin_spend = delegated_spend(&alice, &mut ctx, spend.puzzle, spend.solution)?;

        let result = sign_spend(&alice, coin_spend, false).await;
        assert!(
            matches!(result, Err(WalletError::UnfixedSpend(_))),
            "{result:?}"
        );

        Ok(())
    }

    #[test(tokio::test)]
    async fn test_refuse_repeated_coin() -> anyhow::Result<()> {
        let alice = TestWallet::new(0).await?;
        let mut ctx = SpendContext::new();
        let mut coin_spends = Vec::new();

        for puzzle_hash in [alice.puzzle_hash, Bytes32::new([9; 32])] {
            let conditions = Conditions::new().create_coin(puzzle_hash, 1000, Memos::None);
            let spend = ctx.delegated_spend(conditions)?;
            coin_spends.push(delegated_spend(
                &alice,
                &mut ctx,
                spend.puzzle,
                spend.solution,
            )?);
        }

        let result = alice
            .wallet
            .sign_transaction(
                SpendBundle::new(coin_spends, Signature::default()),
                &alice.agg_sig,
                alice.master_sk.clone(),
                false,
            )
            .await;
        assert!(
            matches!(result, Err(WalletError::RepeatedCoin(_))),
            "{result:?}"
        );

        Ok(())
    }

    /// A spent coin can't be signed for again.
    #[test(tokio::test)]
    async fn test_refuse_spent_coin() -> anyhow::Result<()> {
        let mut alice = TestWallet::new(1000).await?;
        let coin_spends = alice
            .wallet
            .send_xch(vec![(alice.puzzle_hash, 600)], 0, Vec::new(), None)
            .await?;
        let spent = coin_spends[0].coin.coin_id();
        let find = async |alice: &TestWallet, coin_spends: &[CoinSpend]| {
            alice
                .wallet
                .find_signed_coins(coin_spends, &alice.agg_sig, None)
                .await
        };
        find(&alice, &coin_spends).await?;

        alice.transact(coin_spends.clone()).await?;
        alice.wait_for_coins().await;

        assert!(matches!(
            find(&alice, &coin_spends).await,
            Err(WalletError::SpentCoin(coin_id)) if coin_id == spent
        ));

        Ok(())
    }

    /// Apps have puzzles of their own, which can use the wallet's keys in other ways.
    #[test(tokio::test)]
    async fn test_sign_custom_puzzle() -> anyhow::Result<()> {
        let alice = TestWallet::new(0).await?;
        let public_key = synthetic_key(&alice).public_key();
        let coin_spend = quoted_spend(
            Bytes32::new([1; 32]),
            1,
            Conditions::new().with(AggSigMe::new(public_key, vec![7; 32].into())),
        )?;

        let signed = alice
            .wallet
            .find_signed_coins(std::slice::from_ref(&coin_spend), &alice.agg_sig, None)
            .await?;
        assert!(signed.fixed.is_empty());
        assert_eq!(signed.open.len(), 1);

        let spend_bundle = sign_spend(&alice, coin_spend, false).await?;
        assert_ne!(spend_bundle.aggregated_signature, Signature::default());

        Ok(())
    }

    /// Another puzzle can include the wallet's puzzle and what's signed without using them.
    #[test(tokio::test)]
    async fn test_custom_puzzle_with_wallet_puzzle() -> anyhow::Result<()> {
        let alice = TestWallet::new(0).await?;
        let public_key = synthetic_key(&alice).public_key();
        let mut ctx = SpendContext::new();

        let conditions = Conditions::new().create_coin(alice.puzzle_hash, 1000, Memos::None);
        let conditions = ctx.alloc(&conditions)?;
        let quoted = ctx.alloc(&clvm_quote!(conditions))?;
        let message = ctx.tree_hash(quoted).to_vec().into();
        let agg_sig = ctx.alloc(&AggSigMe::new(public_key, message))?;
        let standard = ctx.curry(StandardArgs::new(public_key))?;
        let remark = ctx.alloc(&(1, (standard, (quoted, ()))))?;

        // The solution is the rest of the output.
        let puzzle = ctx.alloc(&clvm_list!(4, clvm_quote!(agg_sig), 1))?;
        let puzzle_hash = ctx.tree_hash(puzzle).into();
        let solution = ctx.alloc(&(remark, conditions))?;
        let spend = Spend::new(puzzle, solution);
        let coin = Coin::new(Bytes32::new([1; 32]), puzzle_hash, 1000);
        ctx.spend(coin, spend)?;

        // The sender of a clawback can have any puzzle, even if the wallet knows the clawback.
        let clawback = ClawbackV2::new(puzzle_hash, alice.puzzle_hash, 1 << 40, 1000, false);
        let mut tx = alice.wallet.db.tx().await?;
        tx.insert_clawback_p2_puzzle(clawback).await?;
        tx.commit().await?;
        let clawback_spend = clawback.sender_spend(&mut ctx, spend)?;
        let coin = Coin::new(Bytes32::new([1; 32]), clawback.tree_hash().into(), 1000);
        ctx.spend(coin, clawback_spend)?;

        // So can the issuer of a revocable token.
        let id = Bytes32::new([1; 32]);
        let parent = Coin::new(id, CatInfo::new(id, None, id).puzzle_hash().into(), 1000);
        let lineage_proof = LineageProof {
            parent_parent_coin_info: id,
            parent_inner_puzzle_hash: id,
            parent_amount: 1000,
        };
        let info = CatInfo::new(id, Some(puzzle_hash), alice.puzzle_hash);
        let coin = Coin::new(parent.coin_id(), info.puzzle_hash().into(), 1000);
        let cat = Cat::new(coin, Some(lineage_proof), info);
        Cat::spend_all(&mut ctx, &[CatSpend::revoke(cat, spend)])?;

        let signed = alice
            .wallet
            .find_signed_coins(&ctx.take(), &alice.agg_sig, None)
            .await?;
        assert!(signed.fixed.is_empty());
        assert_eq!(signed.open.len(), 3);

        Ok(())
    }

    /// The other side of a clawback can spend it too, no matter what the wallet signs.
    #[test(tokio::test)]
    async fn test_sign_clawback_sender() -> anyhow::Result<()> {
        let alice = TestWallet::new(0).await?;
        let mut ctx = SpendContext::new();

        let conditions = Conditions::new().create_coin(alice.puzzle_hash, 1000, Memos::None);
        let spend = StandardLayer::new(synthetic_key(&alice).public_key())
            .spend_with_conditions(&mut ctx, conditions)?;
        let other = Bytes32::new([9; 32]);
        let clawback = ClawbackV2::new(alice.puzzle_hash, other, 1 << 40, 1000, false);
        let spend = clawback.sender_spend(&mut ctx, spend)?;
        let coin = Coin::new(other, clawback.tree_hash().into(), 1000);
        ctx.spend(coin, spend)?;
        let coin_spend = ctx.take().remove(0);

        let signed = alice
            .wallet
            .find_signed_coins(std::slice::from_ref(&coin_spend), &alice.agg_sig, None)
            .await?;
        assert_eq!(signed.open.len(), 1);
        sign_spend(&alice, coin_spend, false).await?;

        Ok(())
    }

    /// Signatures that couldn't be used for the coin in another way are fine.
    #[test(tokio::test)]
    async fn test_sign_other_messages() -> anyhow::Result<()> {
        let alice = TestWallet::new(0).await?;
        let public_key = synthetic_key(&alice).public_key();
        let mut ctx = SpendContext::new();

        let conditions = Conditions::new()
            .create_coin(alice.puzzle_hash, 1000, Memos::None)
            .agg_sig_me(public_key, b"hello".to_vec().into())
            .agg_sig_puzzle(public_key, vec![7; 32].into());
        let spend = ctx.delegated_spend(conditions)?;
        let coin_spend = delegated_spend(&alice, &mut ctx, spend.puzzle, spend.solution)?;

        let signed = alice
            .wallet
            .find_signed_coins(std::slice::from_ref(&coin_spend), &alice.agg_sig, None)
            .await?;
        assert_eq!(signed.fixed.len(), 1);
        sign_spend(&alice, coin_spend, false).await?;

        Ok(())
    }

    /// These coins use the master key, and the conditions aren't quoted.
    #[test(tokio::test)]
    async fn test_sign_arbor() -> anyhow::Result<()> {
        let alice = TestWallet::new(0).await?;
        let master_pk = alice.master_sk.public_key();
        let mut ctx = SpendContext::new();

        let layer = P2DelegatedConditionsLayer::new(master_pk);
        let puzzle = layer.construct_puzzle(&mut ctx)?;
        let puzzle_hash = ctx.tree_hash(puzzle).into();
        let mut tx = alice.wallet.db.tx().await?;
        tx.insert_arbor_p2_puzzle(master_pk).await?;
        tx.commit().await?;

        let conditions = Conditions::new().create_coin(alice.puzzle_hash, 1000, Memos::None);
        let solution = layer.construct_solution(
            &mut ctx,
            P2DelegatedConditionsSolution::new(conditions.into_iter().collect()),
        )?;
        let coin = Coin::new(Bytes32::new([1; 32]), puzzle_hash, 1000);
        ctx.spend(coin, Spend::new(puzzle, solution))?;
        let coin_spend = ctx.take().remove(0);

        let signed = alice
            .wallet
            .find_signed_coins(
                std::slice::from_ref(&coin_spend),
                &alice.agg_sig,
                Some(master_pk),
            )
            .await?;
        assert!(signed.fixed.contains(&coin.coin_id()));

        let spend_bundle = sign_spend(&alice, coin_spend, false).await?;
        assert!(is_fully_signed(
            &spend_bundle.coin_spends,
            &spend_bundle.aggregated_signature,
            &alice.agg_sig
        )?);

        Ok(())
    }

    /// A vault's spends have to be checked, which only happens when it's open.
    #[test(tokio::test)]
    async fn test_refuse_vault_spends_with_master_key() -> anyhow::Result<()> {
        let alice = TestWallet::new(0).await?;
        let master_pk = alice.master_sk.public_key();
        let mut ctx = SpendContext::new();

        let custody = VaultConfig::new(master_pk, key(2).pk, WAIT);
        let vault = create(&alice, custody, true).await?;
        let delegated = ctx.delegated_spend(
            Conditions::new()
                .create_coin(Bytes32::new([66; 32]), 1, Memos::None)
                .send_message(VAULT_MESSAGE_MODE, vec![1; 32].into(), Vec::new()),
        )?;
        let spend = spend_custody_side(&mut ctx, &vault.layout, delegated, &[master_pk])?;
        vault.vault.spend(&mut ctx, &spend)?;
        let custody_spend = ctx.take().remove(0);

        let recovery = VaultConfig::new(key(1).pk, master_pk, WAIT);
        let vault = create(&alice, recovery, true).await?;
        let (spend, _) = spend_recovery_side(
            &mut ctx,
            vault.config(),
            config(5, 6),
            1,
            Conditions::new(),
            &[master_pk],
        )?;
        vault.vault.spend(&mut ctx, &spend)?;
        let recovery_spend = ctx.take().remove(0);

        for coin_spend in [custody_spend, recovery_spend] {
            for partial in [false, true] {
                let result = sign_spend(&alice, coin_spend.clone(), partial).await;
                assert!(matches!(result, Err(WalletError::VaultKey)), "{result:?}");
            }
        }

        Ok(())
    }

    /// What a vault signs is only tied to its puzzle hash, so another puzzle could ask for it.
    #[test(tokio::test)]
    async fn test_refuse_wrong_puzzle() -> anyhow::Result<()> {
        let alice = TestWallet::new(0).await?;
        let master_pk = alice.master_sk.public_key();
        let vault = create(&alice, VaultConfig::new(master_pk, key(2).pk, WAIT), true).await?;

        let mut coin_spend = quoted_spend(
            Bytes32::new([1; 32]),
            1,
            Conditions::new().agg_sig_puzzle(master_pk, vec![7; 32].into()),
        )?;
        assert!(sign_spend(&alice, coin_spend.clone(), false).await.is_ok());

        coin_spend.coin.puzzle_hash = vault.vault.coin.puzzle_hash;

        for partial in [false, true] {
            let result = sign_spend(&alice, coin_spend.clone(), partial).await;
            assert!(
                matches!(result, Err(WalletError::WrongPuzzle(coin_id))
                    if coin_id == coin_spend.coin.coin_id()),
                "{result:?}"
            );
        }

        Ok(())
    }

    #[test(tokio::test)]
    async fn test_is_fully_signed() -> anyhow::Result<()> {
        let alice = TestWallet::new(1000).await?;

        let coin_spends = alice
            .wallet
            .send_xch(vec![(alice.puzzle_hash, 1000)], 0, vec![], None)
            .await?;

        assert!(!is_fully_signed(
            &coin_spends,
            &Signature::default(),
            &alice.agg_sig
        )?);

        let spend_bundle = alice
            .wallet
            .sign_transaction(
                SpendBundle::new(coin_spends, Signature::default()),
                &alice.agg_sig,
                alice.master_sk.clone(),
                false,
            )
            .await?;

        assert!(is_fully_signed(
            &spend_bundle.coin_spends,
            &spend_bundle.aggregated_signature,
            &alice.agg_sig
        )?);

        // Adding the same signatures again makes the bundle invalid.
        let doubled =
            spend_bundle.aggregated_signature.clone() + &spend_bundle.aggregated_signature;

        assert!(!is_fully_signed(
            &spend_bundle.coin_spends,
            &doubled,
            &alice.agg_sig
        )?);

        Ok(())
    }
}
