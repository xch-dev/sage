//! The recovery marker, which lets a vault be found with nothing but its recovery words.
//!
//! It's a coin worth 0 mojos at a puzzle hash made from one BLS recovery key, whose only memo says
//! which vault the key recovers and is signed by the key:
//!
//! ```text
//! puzzle hash: sha256("Sage vault recovery key v1" + public key)
//! memo:        launcher ID + recovery key's signature over
//!              "Sage vault marker v1" + network genesis challenge + launcher ID
//! ```
//!
//! Nobody knows a puzzle with that hash, so the coin can never be spent. The key is public once the
//! vault exists, so anyone can put coins there, and the signature is the only thing that makes one
//! a marker.
//!
//! This format can't change. Recovery words that are written down today have to find their vault
//! years from now.

use chia_wallet_sdk::{
    chia::{
        bls::{sign, verify},
        puzzle_types::Memos,
        sha2::Sha256,
    },
    clvm_traits::FromClvm,
    prelude::*,
};
use sage_database::Database;

use crate::WalletError;

const PUZZLE_HASH_PREFIX: &[u8] = b"Sage vault recovery key v1";
const MESSAGE_PREFIX: &[u8] = b"Sage vault marker v1";
const MEMO_SIZE: usize = 32 + 96;

/// Where the markers of a recovery key are.
pub fn vault_marker_puzzle_hash(recovery_key: PublicKey) -> Bytes32 {
    let mut hasher = Sha256::new();
    hasher.update(PUZZLE_HASH_PREFIX);
    hasher.update(recovery_key.to_bytes());
    hasher.finalize().into()
}

/// What the recovery key signs. It names the network, so that a vault on another network can't be
/// passed off as one on this network.
fn vault_marker_message(genesis_challenge: Bytes32, launcher_id: Bytes32) -> Vec<u8> {
    [
        MESSAGE_PREFIX,
        genesis_challenge.as_ref(),
        launcher_id.as_ref(),
    ]
    .concat()
}

/// Proof that a recovery key belongs to a vault, which is what a marker leaves on chain.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VaultMarker {
    pub recovery_key: PublicKey,
    pub launcher_id: Bytes32,
    pub signature: Signature,
}

impl VaultMarker {
    pub fn sign(
        recovery_key: &SecretKey,
        genesis_challenge: Bytes32,
        launcher_id: Bytes32,
    ) -> Self {
        Self {
            recovery_key: recovery_key.public_key(),
            launcher_id,
            signature: sign(
                recovery_key,
                vault_marker_message(genesis_challenge, launcher_id),
            ),
        }
    }

    pub fn is_valid(&self, genesis_challenge: Bytes32) -> bool {
        verify(
            &self.signature,
            &self.recovery_key,
            vault_marker_message(genesis_challenge, self.launcher_id),
        )
    }

    pub fn puzzle_hash(&self) -> Bytes32 {
        vault_marker_puzzle_hash(self.recovery_key)
    }

    /// The condition that creates the marker, from any coin whose puzzle doesn't wrap it.
    pub fn create_coin(&self, ctx: &mut SpendContext) -> Result<CreateCoin<NodePtr>, WalletError> {
        let mut memo = self.launcher_id.to_vec();
        memo.extend(self.signature.to_bytes());

        Ok(CreateCoin::new(
            self.puzzle_hash(),
            0,
            ctx.memos(&[Bytes::from(memo)])?,
        ))
    }

    /// Reads a memo, which is only a marker if its signature is valid.
    fn from_memo(memo: &[u8], recovery_key: PublicKey, genesis_challenge: Bytes32) -> Option<Self> {
        if memo.len() != MEMO_SIZE {
            return None;
        }

        let (launcher_id, signature) = memo.split_at(32);

        let marker = Self {
            recovery_key,
            launcher_id: Bytes32::new(launcher_id.try_into().ok()?),
            signature: Signature::from_bytes(signature.try_into().ok()?).ok()?,
        };

        marker.is_valid(genesis_challenge).then_some(marker)
    }

    /// Reads a coin's marker from its parent's spend. Coins that aren't markers of the key, for any
    /// reason, are `None` rather than an error, since anyone can make one to get in the way.
    pub fn from_parent_spend(
        coin: Coin,
        puzzle_reveal: &Program,
        solution: &Program,
        recovery_key: PublicKey,
        genesis_challenge: Bytes32,
    ) -> Option<Self> {
        if coin.amount != 0 || coin.puzzle_hash != vault_marker_puzzle_hash(recovery_key) {
            return None;
        }

        let mut allocator = Allocator::new();
        let puzzle = puzzle_reveal.to_clvm(&mut allocator).ok()?;
        let solution = solution.to_clvm(&mut allocator).ok()?;
        let output = run_puzzle(&mut allocator, puzzle, solution).ok()?;

        let create_coin = Conditions::<NodePtr>::from_clvm(&allocator, output)
            .ok()?
            .into_iter()
            .filter_map(Condition::into_create_coin)
            .find(|condition| {
                condition.puzzle_hash == coin.puzzle_hash && condition.amount == coin.amount
            })?;

        Self::from_create_coin(&allocator, &create_coin, recovery_key, genesis_challenge)
    }

    /// Reads a marker from the condition that creates it.
    pub fn from_create_coin(
        allocator: &Allocator,
        create_coin: &CreateCoin<NodePtr>,
        recovery_key: PublicKey,
        genesis_challenge: Bytes32,
    ) -> Option<Self> {
        if create_coin.amount != 0
            || create_coin.puzzle_hash != vault_marker_puzzle_hash(recovery_key)
        {
            return None;
        }

        let Memos::Some(memos) = create_coin.memos else {
            return None;
        };

        let [memo] = <[Bytes; 1]>::from_clvm(allocator, memos).ok()?;

        Self::from_memo(&memo, recovery_key, genesis_challenge)
    }
}

/// The markers which could be put on chain now for the recovery keys that don't have one yet.
pub async fn missing_vault_markers(
    db: &Database,
    launcher_id: Bytes32,
    recovery_keys: impl Iterator<Item = PublicKey> + Send,
) -> Result<Vec<VaultMarker>, WalletError> {
    let mut markers = Vec::new();

    for recovery_key in recovery_keys {
        if let Some(marker) = db.vault_marker(recovery_key).await?
            && marker.coin_id.is_none()
            && let Some(signature) = marker.signature
        {
            markers.push(VaultMarker {
                recovery_key,
                launcher_id,
                signature,
            });
        }
    }

    Ok(markers)
}

#[cfg(test)]
mod tests {
    use hex_literal::hex;

    use crate::quoted_spend;

    use super::*;

    const LAUNCHER_ID: Bytes32 = Bytes32::new([7; 32]);

    fn key() -> SecretKey {
        SecretKey::from_seed(&[1; 32])
    }

    fn genesis_challenge() -> Bytes32 {
        TESTNET11_CONSTANTS.genesis_challenge
    }

    fn marker() -> VaultMarker {
        VaultMarker::sign(&key(), genesis_challenge(), LAUNCHER_ID)
    }

    /// Puts a coin with these memos at the key's puzzle hash, and reads it back.
    fn read(amount: u64, memos: Option<Vec<Vec<u8>>>) -> anyhow::Result<Option<VaultMarker>> {
        let ctx = &mut SpendContext::new();
        let puzzle_hash = vault_marker_puzzle_hash(key().public_key());

        let memos = match memos {
            Some(memos) => ctx.memos(&memos.into_iter().map(Bytes::from).collect::<Vec<_>>())?,
            None => Memos::None,
        };

        let conditions = Conditions::new().create_coin(puzzle_hash, amount, memos);
        let puzzle = ctx.delegated_spend(conditions)?.puzzle;
        let puzzle = ctx.serialize(&puzzle)?;
        let parent = quoted_spend(Bytes32::new([1; 32]), 1, Conditions::new())?.coin;

        Ok(VaultMarker::from_parent_spend(
            Coin::new(parent.coin_id(), puzzle_hash, amount),
            &puzzle,
            &Program::default(),
            key().public_key(),
            genesis_challenge(),
        ))
    }

    fn memo(launcher_id: Bytes32, signature: &Signature) -> Vec<u8> {
        [launcher_id.to_vec(), signature.to_bytes().to_vec()].concat()
    }

    #[test]
    fn test_marker_is_read_back() -> anyhow::Result<()> {
        let marker = marker();
        let memo = memo(LAUNCHER_ID, &marker.signature);
        assert_eq!(memo.len(), 128);
        assert_eq!(read(0, Some(vec![memo]))?, Some(marker));
        Ok(())
    }

    #[test]
    fn test_decoys_are_not_markers() -> anyhow::Result<()> {
        let marker = marker();
        let valid = memo(LAUNCHER_ID, &marker.signature);
        let stranger = SecretKey::from_seed(&[2; 32]);
        let other_launcher_id = Bytes32::new([8; 32]);

        let forged = VaultMarker::sign(&stranger, genesis_challenge(), LAUNCHER_ID);
        let mainnet = VaultMarker::sign(&key(), MAINNET_CONSTANTS.genesis_challenge, LAUNCHER_ID);

        for (name, amount, memos) in [
            ("no memos", 0, None),
            ("empty memos", 0, Some(vec![])),
            ("junk", 0, Some(vec![vec![1, 2, 3]])),
            ("the launcher ID alone", 0, Some(vec![LAUNCHER_ID.to_vec()])),
            ("an invalid point", 0, Some(vec![vec![0xff; 128]])),
            (
                "another key's signature",
                0,
                Some(vec![memo(LAUNCHER_ID, &forged.signature)]),
            ),
            (
                "another network",
                0,
                Some(vec![memo(LAUNCHER_ID, &mainnet.signature)]),
            ),
            (
                "another vault",
                0,
                Some(vec![memo(other_launcher_id, &marker.signature)]),
            ),
            ("an extra memo", 0, Some(vec![valid.clone(), vec![1]])),
            ("a coin with value", 2, Some(vec![valid])),
        ] {
            assert_eq!(read(amount, memos)?, None, "{name}");
        }

        Ok(())
    }

    /// Markers made by any version of Sage have to be found by every later one. These values were
    /// made with the JavaScript build of the Wallet SDK.
    #[test]
    fn test_format_is_fixed() -> anyhow::Result<()> {
        let key = SecretKey::from_bytes(&[0x11; 32])?;
        let marker = VaultMarker::sign(&key, genesis_challenge(), LAUNCHER_ID);

        assert_eq!(
            marker.puzzle_hash(),
            Bytes32::new(hex!(
                "4a73740481ec4a6d9a4c874b0fcde6ddc4af9d684149dd2ead8b37690b5f7818"
            ))
        );
        assert_eq!(
            marker.signature.to_bytes(),
            hex!(
                "a56dccdc79f968b5fcbd89ebdb4240e3d9ecab4747de6fea4fc74196e6128e57e0e1db8c54f271f0bfe3e3c41ef5fcaa05db9ff7359f2bc5ad0b8b73d664339045f5d88674baa541981c88049efa6a9a3d66c3a70dd079787b91756c8d6997d9"
            )
        );

        Ok(())
    }
}
