use std::time::Duration;

use chia_wallet_sdk::prelude::*;
use tokio::{
    sync::Mutex,
    time::{Instant, sleep},
};
use tracing::debug;

use super::verify::verify_handle_with_spends;
use crate::{
    ChainTip, Handle, PeerState, VerifiedHandle, WalletError, WalletPeer, XchandlesError,
    XchandlesIndex,
};

/// How many times to fetch a handle from the API when its slot has been spent in the
/// meantime, which happens whenever a neighboring handle is registered or changed.
pub const MAX_RESOLVE_ATTEMPTS: usize = 3;

/// How far below the peak to look for a transaction block, which carries a timestamp.
/// Transaction blocks are usually only a few blocks apart.
const MAX_TIP_LOOKBACK: u32 = 16;

/// The longest a complete lookup may take. Sage endpoints hold the Sage lock while they
/// run, so a slow API or peer must not stall the rest of the wallet for long. A lookup that
/// times out is treated as unavailable, and falls back to a recently verified mapping.
pub const RESOLVE_TIMEOUT: Duration = Duration::from_secs(15);

/// Finds the latest transaction block at or below the peak, whose timestamp is what
/// on-chain time locks such as handle expiration are checked against.
pub async fn chain_tip(peer: &WalletPeer, peak_height: u32) -> Result<ChainTip, WalletError> {
    for height in (peak_height.saturating_sub(MAX_TIP_LOOKBACK)..=peak_height).rev() {
        if let Some(timestamp) = peer.block_timestamp_if_transaction_block(height).await? {
            return Ok(ChainTip { height, timestamp });
        }
    }

    Err(WalletError::PeerMisbehaved)
}

/// Try a different connection at the preferred block if the first can't answer.
/// The retry may advance to a newer peak, but must not go backwards or switch
/// blocks at the original height. Only a spent slot triggers another index request.
pub async fn resolve_handle<F>(
    index: &impl XchandlesIndex,
    state: &Mutex<PeerState>,
    genesis_challenge: Bytes32,
    registry_launcher_id: Bytes32,
    handle: &Handle,
    get_tip: impl Fn(WalletPeer, u32) -> F,
) -> Result<VerifiedHandle, XchandlesError>
where
    F: Future<Output = Result<ChainTip, WalletError>> + Send,
{
    let deadline = Instant::now() + RESOLVE_TIMEOUT;
    if state.lock().await.peer_count() == 0 {
        return Err(XchandlesError::NoPeers);
    }
    let mut response = index.handle(handle).await?;
    let mut selected = state
        .lock()
        .await
        .verification_peer(None)
        .ok_or(XchandlesError::NoPeers)?;
    let mut retried = false;
    let mut tip = None;
    let mut spent = Vec::new();
    let mut attempt = 1;

    loop {
        let check = async {
            let tip = match tip {
                Some(tip) => tip,
                None => *tip.insert(get_tip(selected.peer.clone(), selected.height).await?),
            };
            verify_handle_with_spends(
                &selected.peer,
                genesis_challenge,
                registry_launcher_id,
                handle,
                &response,
                tip,
                &mut spent,
            )
            .await
        };

        // A puzzle request can use the full deadline. Halfway through, switch
        // only if another peer is eligible then. A None result leaves the
        // original request running, even if an alternate was available before.
        let alternate = async {
            sleep(deadline.saturating_duration_since(Instant::now()) / 2).await;
            state.lock().await.verification_peer(Some(&selected))
        };
        let next = tokio::select! {
            biased;
            result = check => match result {
                // A conflict must block a cached payment even if the peer has
                // moved on. Other answers, including expiry, require a live peer.
                Err(XchandlesError::ConflictingSpend(_)) => return result,
                _ if retried && !state.lock().await.still_at_peak(&selected) => {
                    return Err(XchandlesError::NoPeers);
                }
                Err(XchandlesError::SlotSpent(coin_id)) if attempt < MAX_RESOLVE_ATTEMPTS => {
                    debug!("Slot {coin_id} for {handle} was spent, fetching it again");
                    attempt += 1;
                    response = index.handle(handle).await?;
                    continue;
                }
                Err(error) if !retried && retry_on_another_peer(&error) => {
                    let Some(next) = state.lock().await.verification_peer(Some(&selected)) else {
                        return Err(error);
                    };
                    next
                }
                result => return result,
            },
            Some(next) = alternate, if !retried => next,
        };
        selected = next;
        retried = true;
        tip = None;
    }
}

/// A peer may be unable to supply the chain data. Never retry a rejected mapping,
/// an API error, or a slot already known to have been spent.
fn retry_on_another_peer(error: &XchandlesError) -> bool {
    match error {
        XchandlesError::Wallet(error) => {
            error.is_peer_fault()
                || matches!(error, WalletError::MissingSpend(_) | WalletError::NoPeers)
        }
        XchandlesError::SlotNotFound(_) | XchandlesError::ResolvedSingletonNotFound(_) => true,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_retry_missing_chain_data() {
        let id = Bytes32::default();
        for error in [
            XchandlesError::Wallet(WalletError::MissingSpend(id)),
            XchandlesError::ResolvedSingletonNotFound(id),
        ] {
            assert!(retry_on_another_peer(&error));
        }
        for error in [
            XchandlesError::ResolutionUnavailable,
            XchandlesError::SlotSpent(id),
            XchandlesError::ConflictingSpend(id),
        ] {
            assert!(!retry_on_another_peer(&error));
        }
    }
}
