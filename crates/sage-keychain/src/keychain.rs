use std::collections::HashMap;

use bip39::Mnemonic;
use chia_wallet_sdk::prelude::*;
use rand::{SeedableRng, rngs::SysRng};
use rand_chacha::ChaCha20Rng;

use crate::{
    KeychainError, codec,
    encrypt::{decrypt, encrypt},
    key_data::{KeyData, SecretKeyData},
};

/// Seeds a `ChaCha20` generator from the operating system, like `from_entropy` did in rand 0.8.
fn os_seeded_rng() -> ChaCha20Rng {
    ChaCha20Rng::try_from_rng(&mut SysRng).expect("failed to seed the keychain RNG from the OS")
}

#[derive(Debug)]
pub struct Keychain {
    rng: ChaCha20Rng,
    keys: HashMap<u32, KeyData>,
}

impl Default for Keychain {
    fn default() -> Self {
        Self {
            rng: os_seeded_rng(),
            keys: HashMap::default(),
        }
    }
}

impl Keychain {
    pub fn from_bytes(data: &[u8]) -> Result<Self, KeychainError> {
        let keys = codec::decode(data)?;
        Ok(Self {
            rng: os_seeded_rng(),
            keys,
        })
    }

    pub fn to_bytes(&self) -> Result<Vec<u8>, KeychainError> {
        codec::encode(&self.keys)
    }

    /// Prepare a replacement keychain without removing the live keys until persistence succeeds.
    pub fn to_bytes_without(&self, fingerprints: &[u32]) -> Result<Vec<u8>, KeychainError> {
        let mut keys = self.keys.iter().collect::<HashMap<_, _>>();
        keys.retain(|fingerprint, _| !fingerprints.contains(fingerprint));
        codec::encode(&keys)
    }

    pub fn contains(&self, fingerprint: u32) -> bool {
        self.keys.contains_key(&fingerprint)
    }

    pub fn remove(&mut self, fingerprint: u32) -> bool {
        self.keys.remove(&fingerprint).is_some()
    }

    pub fn fingerprints(&self) -> impl Iterator<Item = u32> + '_ {
        self.keys.keys().copied()
    }

    pub fn extract_public_key(&self, fingerprint: u32) -> Result<Option<PublicKey>, KeychainError> {
        match self.keys.get(&fingerprint) {
            Some(KeyData::Public { master_pk } | KeyData::Secret { master_pk, .. }) => {
                Ok(Some(PublicKey::from_bytes(master_pk)?))
            }
            None => Ok(None),
        }
    }

    pub fn extract_secrets(
        &self,
        fingerprint: u32,
        password: &[u8],
    ) -> Result<(Option<Mnemonic>, Option<SecretKey>), KeychainError> {
        match self.keys.get(&fingerprint) {
            Some(KeyData::Public { .. }) | None => Ok((None, None)),
            Some(KeyData::Secret {
                entropy, encrypted, ..
            }) => {
                let data = decrypt::<SecretKeyData>(encrypted, password)?;

                let mnemonic = if *entropy {
                    Some(Mnemonic::from_entropy(&data.0)?)
                } else {
                    None
                };

                let secret_key = if let Some(mnemonic) = mnemonic.as_ref() {
                    SecretKey::from_seed(&mnemonic.to_seed(""))
                } else {
                    SecretKey::from_bytes(&data.0.try_into().expect("invalid length"))?
                };

                Ok((mnemonic, Some(secret_key)))
            }
        }
    }

    pub fn has_secret_key(&self, fingerprint: u32) -> bool {
        let Some(key_data) = self.keys.get(&fingerprint) else {
            return false;
        };

        match key_data {
            KeyData::Public { .. } => false,
            KeyData::Secret { .. } => true,
        }
    }

    pub fn add_public_key(&mut self, master_pk: &PublicKey) -> Result<u32, KeychainError> {
        let fingerprint = master_pk.get_fingerprint();

        if self.contains(fingerprint) {
            return Err(KeychainError::KeyExists);
        }

        self.keys.insert(
            fingerprint,
            KeyData::Public {
                master_pk: master_pk.to_bytes(),
            },
        );

        Ok(fingerprint)
    }

    pub fn add_secret_key(
        &mut self,
        master_sk: &SecretKey,
        password: &[u8],
    ) -> Result<u32, KeychainError> {
        let master_pk = master_sk.public_key();
        let fingerprint = master_pk.get_fingerprint();

        if self.contains(fingerprint) {
            return Err(KeychainError::KeyExists);
        }

        let encrypted = encrypt(
            password,
            &mut self.rng,
            &SecretKeyData(master_sk.to_bytes().to_vec()),
        )?;

        self.keys.insert(
            fingerprint,
            KeyData::Secret {
                master_pk: master_pk.to_bytes(),
                entropy: false,
                encrypted,
            },
        );

        Ok(fingerprint)
    }

    pub fn add_mnemonic(
        &mut self,
        mnemonic: &Mnemonic,
        password: &[u8],
    ) -> Result<u32, KeychainError> {
        let entropy = mnemonic.to_entropy();
        let seed = mnemonic.to_seed("");
        let master_sk = SecretKey::from_seed(&seed);
        let master_pk = master_sk.public_key();
        let fingerprint = master_pk.get_fingerprint();

        if self.contains(fingerprint) {
            return Err(KeychainError::KeyExists);
        }

        let encrypted = encrypt(password, &mut self.rng, &SecretKeyData(entropy))?;

        self.keys.insert(
            fingerprint,
            KeyData::Secret {
                master_pk: master_pk.to_bytes(),
                entropy: true,
                encrypted,
            },
        );

        Ok(fingerprint)
    }
}

#[cfg(test)]
mod tests {
    use hex_literal::hex;

    use super::*;

    // Keychains written by Sage 0.14.0 (bincode 1, aes-gcm 0.10, argon2 0.5). Existing keychain
    // files must keep decoding, decrypting and re-encoding to the same bytes.
    const MNEMONIC_KEYCHAIN: [u8; 197] = hex!(
        "0100000000000000edde5d5b010000003000000000000000827af93158c0542a234c76fcdfd54766dc39405b259c25f6fc90ca47fb0c73a8f5c745a4489b0a0ed7662044021bac53013800000000000000c4ec57ff7526119a9e3901b3eb44080501f06ddaaf991a7f4e44683c3a4e68340136c02c74d5ddef1038b4d6b52d8047f23867cbd45219370c00000000000000052a62ee65511a5d129d4ed620000000000000009a45c67d3e96a7e5007c110ede34dec579a5b94256d018e6956445b516b92be5"
    );
    const SECRET_KEY_KEYCHAIN: [u8; 197] = hex!(
        "010000000000000066617fc4010000003000000000000000a010d140e7c43146b5bb59695e6c444abbb62e964a535d0034351a90d1192bff0130de95f9bbc58af254c4dab4e65d3a003800000000000000308442b9ab3b0f9db4a8dd9bf4dfa3f4f9166e8d640d46419c2c7fdcb09c4e8c5ecd2e57386b1b9a7c8c6c06d989aeef5885b9a249e2f19a0c0000000000000032aed62230d2cd2fdbf3974520000000000000008e4fac809cbb3b162c953458183c8dea559aad29727c4b253ef9473b3a1a87d8"
    );
    const PUBLIC_KEY_KEYCHAIN: [u8; 72] = hex!(
        "01000000000000005c31e1140000000030000000000000008b1afd3dff22960b4783961c76975be82653b2303ea6a90134a3706c48b461916223b478feb3397722a69234a9ea13e0"
    );

    const MNEMONIC: &str = "abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon art";

    #[test]
    fn decodes_legacy_mnemonic_keychain() -> Result<(), KeychainError> {
        let keychain = Keychain::from_bytes(&MNEMONIC_KEYCHAIN)?;
        assert_eq!(keychain.fingerprints().collect::<Vec<_>>(), [1_532_878_573]);
        assert!(keychain.has_secret_key(1_532_878_573));

        let (mnemonic, secret_key) = keychain.extract_secrets(1_532_878_573, b"password")?;
        let expected = Mnemonic::parse(MNEMONIC)?;
        assert_eq!(mnemonic, Some(expected.clone()));
        assert_eq!(
            secret_key.map(|sk| sk.to_bytes()),
            Some(SecretKey::from_seed(&expected.to_seed("")).to_bytes())
        );

        assert!(matches!(
            keychain.extract_secrets(1_532_878_573, b"wrong"),
            Err(KeychainError::Decrypt)
        ));
        assert_eq!(keychain.to_bytes()?, MNEMONIC_KEYCHAIN);
        Ok(())
    }

    #[test]
    fn decodes_legacy_secret_key_keychain() -> Result<(), KeychainError> {
        let keychain = Keychain::from_bytes(&SECRET_KEY_KEYCHAIN)?;
        assert_eq!(keychain.fingerprints().collect::<Vec<_>>(), [3_296_682_342]);

        let (mnemonic, secret_key) = keychain.extract_secrets(3_296_682_342, b"hunter2")?;
        assert_eq!(mnemonic, None);
        assert_eq!(
            secret_key.map(|sk| sk.to_bytes()),
            Some(hex!(
                "4dd013415145448a6cc711334acb0faf177b8bcaf50f121249b61529b9aa7380"
            ))
        );
        assert_eq!(keychain.to_bytes()?, SECRET_KEY_KEYCHAIN);
        Ok(())
    }

    #[test]
    fn decodes_legacy_public_key_keychain() -> Result<(), KeychainError> {
        let keychain = Keychain::from_bytes(&PUBLIC_KEY_KEYCHAIN)?;
        assert!(!keychain.has_secret_key(350_302_556));
        assert_eq!(
            keychain
                .extract_public_key(350_302_556)?
                .map(|pk| pk.to_bytes()),
            Some(hex!(
                "8b1afd3dff22960b4783961c76975be82653b2303ea6a90134a3706c48b461916223b478feb3397722a69234a9ea13e0"
            ))
        );
        assert_eq!(
            keychain
                .extract_secrets(350_302_556, b"")?
                .1
                .map(|sk| sk.to_bytes()),
            None
        );
        assert_eq!(keychain.to_bytes()?, PUBLIC_KEY_KEYCHAIN);
        Ok(())
    }

    #[test]
    fn round_trips_new_keys() -> Result<(), KeychainError> {
        let mnemonic = Mnemonic::parse(MNEMONIC)?;
        let secret_key = SecretKey::from_seed(&[7; 32]);

        let mut keychain = Keychain::default();
        let mnemonic_fingerprint = keychain.add_mnemonic(&mnemonic, b"password")?;
        let secret_key_fingerprint = keychain.add_secret_key(&secret_key, b"hunter2")?;
        assert!(matches!(
            keychain.add_mnemonic(&mnemonic, b"password"),
            Err(KeychainError::KeyExists)
        ));

        let keychain = Keychain::from_bytes(&keychain.to_bytes()?)?;
        assert_eq!(
            keychain
                .extract_secrets(mnemonic_fingerprint, b"password")?
                .0,
            Some(mnemonic)
        );
        assert_eq!(
            keychain
                .extract_secrets(secret_key_fingerprint, b"hunter2")?
                .1
                .map(|sk| sk.to_bytes()),
            Some(secret_key.to_bytes())
        );

        let remaining = Keychain::from_bytes(&keychain.to_bytes_without(&[mnemonic_fingerprint])?)?;
        assert_eq!(
            remaining.fingerprints().collect::<Vec<_>>(),
            [secret_key_fingerprint]
        );
        Ok(())
    }
}
