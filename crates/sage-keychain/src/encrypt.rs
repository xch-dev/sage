use aes_gcm::{
    Aes256Gcm, Key, KeyInit,
    aead::{Aead, Generate, Nonce},
};
use argon2::Argon2;
use rand::{CryptoRng, RngExt};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_with::{Bytes, serde_as};

use crate::{KeychainError, codec};

#[serde_as]
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Encrypted {
    #[serde_as(as = "Bytes")]
    pub ciphertext: Vec<u8>,
    #[serde_as(as = "Bytes")]
    pub nonce: Vec<u8>,
    #[serde_as(as = "Bytes")]
    pub salt: [u8; 32],
}

fn encryption_key(password: &[u8], salt: &[u8]) -> Result<Key<Aes256Gcm>, KeychainError> {
    let mut key_material = [0; 32];
    Argon2::default()
        .hash_password_into(password, salt, &mut key_material)
        .map_err(KeychainError::Argon2)?;
    Ok(Key::<Aes256Gcm>::from(key_material))
}

pub fn encrypt(
    password: &[u8],
    rng: &mut impl CryptoRng,
    data: &impl Serialize,
) -> Result<Encrypted, KeychainError> {
    let salt: [u8; 32] = rng.random();
    let key = encryption_key(password, &salt)?;
    let cipher = Aes256Gcm::new(&key);
    let nonce = Nonce::<Aes256Gcm>::generate_from_rng(rng);

    let data = codec::encode(data)?;
    let ciphertext = cipher
        .encrypt(&nonce, data.as_ref())
        .map_err(|_| KeychainError::Encrypt)?;

    Ok(Encrypted {
        ciphertext,
        nonce: nonce.to_vec(),
        salt,
    })
}

pub fn decrypt<T>(encrypted: &Encrypted, password: &[u8]) -> Result<T, KeychainError>
where
    T: DeserializeOwned,
{
    let key = encryption_key(password, &encrypted.salt)?;
    let cipher = Aes256Gcm::new(&key);

    let nonce = Nonce::<Aes256Gcm>::try_from(encrypted.nonce.as_slice())
        .map_err(|_| KeychainError::Decrypt)?;
    let ciphertext = encrypted.ciphertext.as_ref();
    let data = cipher
        .decrypt(&nonce, ciphertext)
        .map_err(|_| KeychainError::Decrypt)?;

    codec::decode(&data)
}
