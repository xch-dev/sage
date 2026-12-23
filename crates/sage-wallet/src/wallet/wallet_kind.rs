use chia_wallet_sdk::prelude::*;

/// What a wallet is made of, which determines how its addresses are found and how it signs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WalletKind {
    /// A BLS key, whose standard addresses are derived from the unhardened intermediate key.
    Bls { intermediate_pk: PublicKey },
    /// A list of watched p2 puzzle hashes, stored in the database as external p2 puzzles. Their
    /// puzzle reveals are unknown, so the wallet can't derive addresses or spend.
    Watch,
    /// A vault, whose addresses only depend on its launcher ID. Its coins are spent by a message
    /// from the vault, which has to be spent with enough of its keys.
    Vault {
        launcher_id: Bytes32,
        /// The vault's keys that this wallet can sign with.
        keys: Vec<PublicKey>,
    },
}

impl WalletKind {
    pub fn launcher_id(&self) -> Option<Bytes32> {
        match self {
            Self::Vault { launcher_id, .. } => Some(*launcher_id),
            Self::Bls { .. } | Self::Watch => None,
        }
    }
}
