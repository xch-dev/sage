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
    use chia_wallet_sdk::chia::bls::master_to_wallet_unhardened;
    use sage_database::VaultConfig;
    use test_log::test;

    use crate::{
        TestWallet, VAULT_MESSAGE_MODE, WAIT, config, create, key, quoted_spend,
        spend_everyday_side, spend_recovery_side,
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

    /// A vault's spends have to be checked, which only happens when it's open.
    #[test(tokio::test)]
    async fn test_refuse_vault_spends_with_master_key() -> anyhow::Result<()> {
        let alice = TestWallet::new(0).await?;
        let master_pk = alice.master_sk.public_key();
        let mut ctx = SpendContext::new();

        let everyday = VaultConfig::new(master_pk, key(2).pk, WAIT);
        let vault = create(&alice, everyday, true).await?;
        let delegated = ctx.delegated_spend(
            Conditions::new()
                .create_coin(Bytes32::new([66; 32]), 1, Memos::None)
                .send_message(VAULT_MESSAGE_MODE, vec![1; 32].into(), Vec::new()),
        )?;
        let spend = spend_everyday_side(&mut ctx, &vault.layout, delegated, &[master_pk])?;
        vault.vault.spend(&mut ctx, &spend)?;
        let everyday_spend = ctx.take().remove(0);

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

        for coin_spend in [everyday_spend, recovery_spend] {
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
