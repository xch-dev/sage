use std::{
    collections::{HashMap, HashSet},
    net::IpAddr,
};

use bincode::{
    config::legacy,
    error::{DecodeError, EncodeError},
};
use serde::{Deserialize, Serialize};

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
pub struct Peers {
    pub connections: HashSet<IpAddr>,
    pub user_managed: HashSet<IpAddr>,
    pub banned: HashMap<IpAddr, u64>,
}

// The peers file was written with bincode 1, which bincode 2's `legacy` config matches byte for
// byte.
impl Peers {
    pub fn to_bytes(&self) -> Result<Vec<u8>, EncodeError> {
        bincode::serde::encode_to_vec(self, legacy())
    }

    pub fn from_bytes(bytes: &[u8]) -> Result<Self, DecodeError> {
        Ok(bincode::serde::decode_from_slice(bytes, legacy())?.0)
    }
}

#[cfg(test)]
mod tests {
    use hex_literal::hex;

    use super::*;

    // A peers file written by Sage 0.14.0 (bincode 1).
    const LEGACY_PEERS: [u8; 68] = hex!(
        "0100000000000000000000000102030401000000000000000100000020010db800000000000000000000000101000000000000000000000005060708d202964900000000"
    );

    #[test]
    fn decodes_legacy_peers_file() {
        let peers = Peers::from_bytes(&LEGACY_PEERS).expect("legacy peers file decodes");

        assert_eq!(
            peers.connections,
            HashSet::from(["1.2.3.4".parse().unwrap()])
        );
        assert_eq!(
            peers.user_managed,
            HashSet::from(["2001:db8::1".parse().unwrap()])
        );
        assert_eq!(
            peers.banned,
            HashMap::from([("5.6.7.8".parse().unwrap(), 1_234_567_890)])
        );
        assert_eq!(peers.to_bytes().unwrap(), LEGACY_PEERS);
    }
}
