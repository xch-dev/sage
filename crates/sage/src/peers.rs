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

impl Peers {
    // The peers file was written with bincode 1, which `legacy` matches byte for byte.
    pub fn to_bytes(&self) -> Result<Vec<u8>, EncodeError> {
        bincode::serde::encode_to_vec(self, legacy())
    }

    pub fn from_bytes(bytes: &[u8]) -> Result<Self, DecodeError> {
        Ok(bincode::serde::decode_from_slice(bytes, legacy())?.0)
    }
}
