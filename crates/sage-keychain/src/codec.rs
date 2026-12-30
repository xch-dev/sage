//! Serialization for keychain data.
//!
//! Keychain files were written with bincode 1's default `serialize`, so this uses bincode 2's
//! `legacy` configuration (little endian, fixed-width integers, no size limit), which produces the
//! same bytes. Like bincode 1's `deserialize`, trailing bytes after the value are ignored.

use bincode::config::legacy;
use serde::{Serialize, de::DeserializeOwned};

use crate::KeychainError;

pub(crate) fn encode(value: &impl Serialize) -> Result<Vec<u8>, KeychainError> {
    Ok(bincode::serde::encode_to_vec(value, legacy())?)
}

pub(crate) fn decode<T: DeserializeOwned>(bytes: &[u8]) -> Result<T, KeychainError> {
    Ok(bincode::serde::decode_from_slice(bytes, legacy())?.0)
}
