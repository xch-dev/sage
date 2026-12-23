use chia_wallet_sdk::{driver::VaultVersion, prelude::*};

/// A key, or another vault, that can sign for one side of a vault.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum VaultMember {
    Bls {
        public_key: PublicKey,
        puzzle_signed: bool,
    },
    Secp256r1 {
        public_key: R1PublicKey,
        puzzle_signed: bool,
    },
    Secp256k1 {
        public_key: K1PublicKey,
        puzzle_signed: bool,
    },
    Passkey {
        public_key: R1PublicKey,
        puzzle_signed: bool,
    },
    /// Another vault, which approves a spend by sending a message to this one.
    Singleton {
        launcher_id: Bytes32,
        puzzle_signed: bool,
    },
}

impl VaultMember {
    /// A BLS key which signs for the vault's puzzle rather than one of its coins, so that what it
    /// signs stays valid when the vault is used for something else. This is the everyday key of a
    /// vault that Sage creates.
    pub fn everyday(public_key: PublicKey) -> Self {
        Self::Bls {
            public_key,
            puzzle_signed: true,
        }
    }

    /// A BLS key which signs for one vault coin. This is the recovery key of a vault that Sage
    /// creates.
    pub fn recovery(public_key: PublicKey) -> Self {
        Self::Bls {
            public_key,
            puzzle_signed: false,
        }
    }

    /// Whether signatures by this member are for the vault's puzzle, rather than one of its coins.
    pub fn is_puzzle_signed(&self) -> bool {
        match self {
            Self::Bls { puzzle_signed, .. }
            | Self::Secp256r1 { puzzle_signed, .. }
            | Self::Secp256k1 { puzzle_signed, .. }
            | Self::Passkey { puzzle_signed, .. }
            | Self::Singleton { puzzle_signed, .. } => *puzzle_signed,
        }
    }

    pub fn bls_key(&self) -> Option<PublicKey> {
        match self {
            Self::Bls { public_key, .. } => Some(*public_key),
            _ => None,
        }
    }
}

/// The members of one side of a vault, of which `threshold` must sign. Their order means nothing, and
/// isn't kept on chain, so it's ignored when these are compared.
#[derive(Debug, Clone, Eq)]
pub struct VaultSigners {
    pub members: Vec<VaultMember>,
    pub threshold: usize,
}

impl VaultSigners {
    pub fn new(members: Vec<VaultMember>, threshold: usize) -> Self {
        Self { members, threshold }
    }

    pub fn single(member: VaultMember) -> Self {
        Self::new(vec![member], 1)
    }

    pub fn bls_keys(&self) -> impl Iterator<Item = PublicKey> + '_ {
        self.members.iter().filter_map(VaultMember::bls_key)
    }

    /// Whether the keys are enough to sign for this side.
    pub fn can_sign_with(&self, keys: &[PublicKey]) -> bool {
        self.bls_keys().filter(|key| keys.contains(key)).count() >= self.threshold
    }
}

impl PartialEq for VaultSigners {
    fn eq(&self, other: &Self) -> bool {
        let count = |members: &[VaultMember], member| {
            members.iter().filter(|other| *other == member).count()
        };

        self.threshold == other.threshold
            && self.members.len() == other.members.len()
            && self
                .members
                .iter()
                .all(|member| count(&self.members, member) == count(&other.members, member))
    }
}

/// A vault in its normal state. The everyday side can spend it at any time, and the recovery side
/// can only start replacing the everyday side, which takes at least the recovery wait.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VaultConfig {
    pub everyday: VaultSigners,
    pub recovery: VaultSigners,
    /// The recovery wait, in seconds.
    pub wait: u64,
    pub version: VaultVersion,
}

impl VaultConfig {
    /// A vault with one everyday key and one recovery key, as Sage creates them.
    pub fn new(everyday: PublicKey, recovery: PublicKey, wait: u64) -> Self {
        Self {
            everyday: VaultSigners::single(VaultMember::everyday(everyday)),
            recovery: VaultSigners::single(VaultMember::recovery(recovery)),
            wait,
            version: VaultVersion::ForceSingletonRecreation,
        }
    }
}

/// A vault whose recovery has started. The everyday side can still stop it, and once the wait is
/// over anyone can finish it, which turns the vault into the target.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VaultRecoveryConfig {
    pub everyday: VaultSigners,
    /// The recovery wait, in seconds.
    pub wait: u64,
    pub version: VaultVersion,
    pub target: VaultConfig,
    /// The amount of the vault coin that finishing creates.
    pub amount: u64,
    /// Whether finishing can only do what was planned when the recovery started. If not, whoever
    /// finishes it can add to it, without a signature.
    pub is_sealed: bool,
}

/// Everything about a vault coin's inner puzzle.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VaultLayout {
    Active(VaultConfig),
    Recovering(Box<VaultRecoveryConfig>),
}

impl VaultLayout {
    /// The side that can spend the vault now.
    pub fn everyday(&self) -> &VaultSigners {
        match self {
            Self::Active(config) => &config.everyday,
            Self::Recovering(config) => &config.everyday,
        }
    }
}
