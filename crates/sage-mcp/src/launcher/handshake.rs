use std::io;

use anyhow::bail;
use hmac::{Hmac, Mac};
use sha2::Sha256;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, copy, sink};
use tracing::error;

use crate::{AgentStore, AgentToken, random_bytes};

const VERSION: &[u8; 8] = b"sagemcp1";
/// What Sage's answer starts with.
const ACCEPTED: u8 = 0;
const UNKNOWN_TOKEN: u8 = 1;
const OTHER_VERSION: u8 = 2;
const UNAVAILABLE: u8 = 3;
const HELLO_LEN: usize = VERSION.len() + 32 + 32;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum HandshakeError {
    /// It says that it doesn't know the token.
    UnknownToken,
    /// It says that it can't talk to this version of the launcher.
    OtherVersion,
    /// It hung up, or can't check tokens now.
    Unavailable,
    /// Its proof is wrong, so it isn't Sage.
    Impostor,
}

fn mac(token_hash: &str, label: &[u8], hello: &[u8], nonce: &[u8]) -> Hmac<Sha256> {
    let mut mac =
        Hmac::<Sha256>::new_from_slice(token_hash.as_bytes()).expect("HMAC takes any key length");
    for part in [label, hello, nonce] {
        mac.update(part);
    }
    mac
}

fn digest(mac: Hmac<Sha256>) -> [u8; 32] {
    mac.finalize().into_bytes().into()
}

/// Names the token without giving away its hash, which is the key for everything else.
fn key_id(token_hash: &str) -> [u8; 32] {
    digest(mac(token_hash, b"id", &[], &[]))
}

/// Hides the token from anyone without its hash, such as a program passing messages along.
fn mask(token_hash: &str, hello: &[u8], nonce: &[u8], token: [u8; 32]) -> [u8; 32] {
    let mut masked = digest(mac(token_hash, b"token", hello, nonce));
    for (byte, token) in masked.iter_mut().zip(token) {
        *byte ^= token;
    }
    masked
}

/// Proves that this launcher has `token`, after the other side has proved that it's Sage.
pub(crate) async fn authenticate_to_sage(
    stream: &mut (impl AsyncRead + AsyncWrite + Unpin),
    token: &AgentToken,
) -> Result<(), HandshakeError> {
    let token_hash = token.hash();
    let mut hello = [0; HELLO_LEN];
    hello[..8].copy_from_slice(VERSION);
    hello[8..40].copy_from_slice(&key_id(&token_hash));
    hello[40..].copy_from_slice(&random_bytes());

    let mut answer = [0; 64];
    let exchange = async {
        stream.write_all(&hello).await?;
        stream.flush().await?;
        let status = stream.read_u8().await?;
        if status == ACCEPTED {
            stream.read_exact(&mut answer).await?;
        }
        io::Result::Ok(status)
    };
    match exchange.await {
        Ok(ACCEPTED) => {}
        Ok(UNKNOWN_TOKEN) => return Err(HandshakeError::UnknownToken),
        Ok(OTHER_VERSION) => return Err(HandshakeError::OtherVersion),
        Ok(_) | Err(_) => return Err(HandshakeError::Unavailable),
    }

    let (nonce, proof) = answer.split_at(32);
    mac(&token_hash, b"sage", &hello, nonce)
        .verify_slice(proof)
        .map_err(|_| HandshakeError::Impostor)?;

    let masked = mask(&token_hash, &hello, nonce, token.bytes());
    let send = async {
        stream.write_all(&masked).await?;
        stream.flush().await
    };
    send.await
        .map_err(|_: io::Error| HandshakeError::Unavailable)
}

/// Finds out which agent's launcher this is, and returns the hash of its token.
pub(crate) async fn authenticate_launcher(
    stream: &mut (impl AsyncRead + AsyncWrite + Unpin),
    store: &AgentStore,
) -> anyhow::Result<String> {
    let mut hello = [0; HELLO_LEN];
    // Read first, since the rest may differ in another version.
    stream.read_exact(&mut hello[..VERSION.len()]).await?;
    if !hello.starts_with(VERSION) {
        return refuse(stream, OTHER_VERSION, "it uses another version").await;
    }
    stream.read_exact(&mut hello[VERSION.len()..]).await?;

    let hashes = match store.token_hashes().await {
        Ok(hashes) => hashes,
        Err(err) => {
            error!("agent token lookup failed: {err:#}");
            return refuse(stream, UNAVAILABLE, "tokens can't be checked").await;
        }
    };
    let known = hashes.into_iter().find(|hash| key_id(hash) == hello[8..40]);
    let Some(token_hash) = known else {
        return refuse(stream, UNKNOWN_TOKEN, "its token isn't known").await;
    };

    let nonce = random_bytes();
    let proof = digest(mac(&token_hash, b"sage", &hello, &nonce));
    stream
        .write_all(&[&[ACCEPTED][..], &nonce, &proof].concat())
        .await?;
    stream.flush().await?;

    // The hash alone isn't enough, so a copy of the database can't be used to call Sage.
    let mut masked = [0; 32];
    stream.read_exact(&mut masked).await?;
    let token = AgentToken::from_bytes(mask(&token_hash, &hello, &nonce, masked));
    if token.hash() != token_hash {
        bail!("the launcher doesn't have the token");
    }
    Ok(token_hash)
}

/// Tells the launcher why before hanging up.
async fn refuse(
    stream: &mut (impl AsyncRead + AsyncWrite + Unpin),
    status: u8,
    reason: &str,
) -> anyhow::Result<String> {
    stream.write_u8(status).await?;
    stream.flush().await?;
    // Waits for the launcher to hang up. On Windows, closing before it has read this could lose it.
    let _ = copy(stream, &mut sink()).await;
    bail!("refused a launcher because {reason}");
}

#[cfg(test)]
mod tests {
    use std::{pin::pin, time::Duration};

    use sage_auth::WalletScope;
    use tempfile::{TempDir, tempdir};
    use tokio::{
        io::{DuplexStream, duplex},
        time::sleep,
    };

    use super::*;
    use crate::{agent, open_store};

    async fn store_with(token: &AgentToken) -> (AgentStore, TempDir) {
        let dir = tempdir().unwrap();
        let store = open_store(dir.path()).await;
        store
            .insert_agent(&agent(&[], WalletScope::AllWallets), &token.hash())
            .await
            .unwrap();
        (store, dir)
    }

    #[tokio::test]
    async fn both_sides_accept_the_right_token() {
        let token = AgentToken::generate();
        let (store, _dir) = store_with(&token).await;
        let (mut launcher, mut sage) = duplex(1024);

        let (sent, found) = tokio::join!(
            authenticate_to_sage(&mut launcher, &token),
            authenticate_launcher(&mut sage, &store)
        );
        sent.unwrap();
        assert_eq!(found.unwrap(), token.hash());
    }

    #[tokio::test]
    async fn an_unknown_token_is_refused() {
        let (store, _dir) = store_with(&AgentToken::generate()).await;
        let (sent, found) = attempt(&AgentToken::generate(), &store).await;
        assert_eq!(sent, Err(HandshakeError::UnknownToken));
        found.unwrap_err();
    }

    #[tokio::test]
    async fn a_failed_lookup_is_not_blamed_on_the_token() {
        let token = AgentToken::generate();
        let (store, _dir) = store_with(&token).await;
        store.close().await;
        let (sent, found) = attempt(&token, &store).await;
        assert_eq!(sent, Err(HandshakeError::Unavailable));
        found.unwrap_err();
    }

    #[tokio::test]
    async fn another_version_is_told_so() {
        let (store, _dir) = store_with(&AgentToken::generate()).await;
        let (mut launcher, mut sage) = duplex(1024);
        let hello = [&b"sagemcp9"[..], &[0; HELLO_LEN]].concat();
        launcher.write_all(&hello).await.unwrap();

        let mut refusing = pin!(authenticate_launcher(&mut sage, &store));
        let status = tokio::select! {
            _ = &mut refusing => panic!("Sage hung up first"),
            status = async {
                // Gives Sage time to hang up too early.
                sleep(Duration::from_millis(50)).await;
                launcher.read_u8().await.unwrap()
            } => status,
        };
        assert_eq!(status, OTHER_VERSION);
        drop(launcher);
        refusing.await.unwrap_err();
    }

    async fn attempt(
        token: &AgentToken,
        store: &AgentStore,
    ) -> (Result<(), HandshakeError>, anyhow::Result<String>) {
        let (mut launcher, mut sage) = duplex(1024);
        let client = async move { authenticate_to_sage(&mut launcher, token).await };
        tokio::join!(client, authenticate_launcher(&mut sage, store))
    }

    /// Answers like Sage would, but with `proof`, and returns whatever else the launcher sends.
    async fn impostor(
        mut stream: DuplexStream,
        proof: impl FnOnce(&[u8]) -> [u8; 64],
    ) -> (Vec<u8>, Vec<u8>) {
        let mut hello = vec![0; HELLO_LEN];
        stream.read_exact(&mut hello).await.unwrap();
        stream.write_u8(ACCEPTED).await.unwrap();
        stream.write_all(&proof(&hello)).await.unwrap();
        let mut rest = Vec::new();
        stream.read_to_end(&mut rest).await.unwrap();
        (hello, rest)
    }

    #[tokio::test]
    async fn an_impostor_learns_neither_the_token_nor_its_hash() {
        let token = AgentToken::generate();
        let (mut launcher, other) = duplex(1024);
        let client = async {
            let result = authenticate_to_sage(&mut launcher, &token).await;
            drop(launcher);
            result
        };

        // Sends the launcher's own values back to it.
        let (result, (hello, rest)) = tokio::join!(
            client,
            impostor(other, |hello| hello[8..].try_into().unwrap())
        );
        assert_eq!(result, Err(HandshakeError::Impostor));
        assert!(rest.is_empty());
        let hash = hex::decode(token.hash()).unwrap();
        for secret in [&token.bytes()[..], &hash] {
            assert!(!hello.windows(32).any(|part| part == secret));
        }
    }

    #[tokio::test]
    async fn the_stored_hash_is_not_enough_to_get_in() {
        let token = AgentToken::generate();
        let (store, _dir) = store_with(&token).await;
        let (mut thief, mut sage) = duplex(1024);
        let hash = token.hash();

        let client = async {
            let hello = [&VERSION[..], &key_id(&hash), &random_bytes()].concat();
            thief.write_all(&hello).await.unwrap();
            assert_eq!(thief.read_u8().await.unwrap(), ACCEPTED);
            let mut answer = [0; 64];
            thief.read_exact(&mut answer).await.unwrap();
            // Everything can be computed from the hash but the token itself.
            let masked = mask(&hash, &hello, &answer[..32], random_bytes());
            thief.write_all(&masked).await.unwrap();
        };
        let ((), found) = tokio::join!(client, authenticate_launcher(&mut sage, &store));
        found.unwrap_err();
    }

    #[tokio::test]
    async fn a_recorded_exchange_cannot_be_replayed() {
        let token = AgentToken::generate();
        let (store, _dir) = store_with(&token).await;
        let hash = token.hash();
        let hello = [&VERSION[..], &key_id(&hash), &random_bytes()].concat();
        let old = mask(&hash, &hello, &random_bytes(), token.bytes());

        let (mut replay, mut sage) = duplex(1024);
        let client = async {
            replay.write_all(&hello).await.unwrap();
            replay.write_all(&old).await.unwrap();
        };
        let ((), found) = tokio::join!(client, authenticate_launcher(&mut sage, &store));
        found.unwrap_err();
    }
}
