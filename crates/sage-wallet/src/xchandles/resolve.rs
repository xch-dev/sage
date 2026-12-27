use std::time::Duration;

use chia_wallet_sdk::prelude::*;
use tokio::{
    sync::Mutex,
    time::{Instant, sleep},
};
use tracing::debug;

use super::verify::verify_handle_with_spends;
use crate::{
    ChainTip, Handle, HeaderInfo, PeerState, VerificationPeer, VerifiedHandle, WalletError,
    WalletPeer, XchandlesError, XchandlesIndex,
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
async fn chain_tip(
    selected: &VerificationPeer,
    get_header: &impl AsyncFn(&WalletPeer, u32) -> Result<HeaderInfo, WalletError>,
) -> Result<ChainTip, WalletError> {
    let peak_height = selected.height;
    let mut expected = selected.header_hash;
    for height in (peak_height.saturating_sub(MAX_TIP_LOOKBACK)..=peak_height).rev() {
        let header = get_header(&selected.peer, height).await?;
        // A reorg can reach a header request before its peak announcement.
        // Follow the actual links, including blocks without a timestamp.
        if header.hash != expected {
            return Err(WalletError::Reorg);
        }
        if let Some(timestamp) = header.timestamp {
            return Ok(ChainTip { height, timestamp });
        }
        expected = header.previous_hash;
    }

    Err(WalletError::PeerMisbehaved)
}

/// Try a different connection at the preferred block if the first can't answer.
/// The retry may advance to a newer peak, but must not go backwards or switch
/// blocks at the original height. Only a spent slot triggers another index request.
pub async fn resolve_handle(
    index: &impl XchandlesIndex,
    state: &Mutex<PeerState>,
    genesis_challenge: Bytes32,
    registry_launcher_id: Bytes32,
    handle: &Handle,
    get_header: impl AsyncFn(&WalletPeer, u32) -> Result<HeaderInfo, WalletError>,
) -> Result<VerifiedHandle, XchandlesError> {
    let deadline = Instant::now() + RESOLVE_TIMEOUT;
    if state.lock().await.peer_count() == 0 {
        return Err(XchandlesError::NoPeers);
    }
    let mut response = index.handle(handle).await?;
    let primary = state
        .lock()
        .await
        .verification_peer(None)
        .ok_or(XchandlesError::NoPeers)?;
    let mut backup = None;
    let mut tip = None;
    let mut spent = Vec::new();
    let mut attempt = 1;

    loop {
        let selected = backup.as_ref().unwrap_or(&primary);
        let retried = backup.is_some();
        let verify = async {
            let tip = match tip {
                Some(tip) => tip,
                None => *tip.insert(chain_tip(selected, &get_header).await?),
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
        let check = async {
            // Neither a stale connection nor waiting for the peer-state lock
            // may turn conflicting evidence into a cacheable failure.
            let result = verify.await;
            match result {
                Err(
                    XchandlesError::ConflictingSpend(_)
                    | XchandlesError::Wallet(WalletError::Reorg),
                ) => result,
                _ if retried && !state.lock().await.still_at_peak(selected) => {
                    Err(XchandlesError::NoPeers)
                }
                _ => result,
            }
        };

        // A puzzle request can use the full deadline. Halfway through, switch
        // only if another peer is eligible then. A None result leaves the
        // original request running, even if an alternate was available before.
        let alternate = async {
            sleep(deadline.saturating_duration_since(Instant::now()) / 2).await;
            state.lock().await.verification_peer(Some(selected))
        };
        // Either connection can announce a rollback that invalidates the
        // cached owner. Keep both subscriptions through the retry.
        let mut first = primary.reorg.clone();
        let mut second = selected.reorg.clone();
        let rollback = async move {
            tokio::select! {
                _ = first.changed() => (),
                _ = second.changed(), if retried => (),
            }
        };
        tokio::pin!(rollback);
        let next = tokio::select! {
            biased;
            result = check => match result {
                Err(XchandlesError::ConflictingSpend(_)) => return result,
                _ if primary.reorg.has_changed().unwrap_or(true) || selected.reorg.has_changed().unwrap_or(true) => {
                    return Err(WalletError::Reorg.into());
                }
                Err(XchandlesError::SlotSpent(coin_id)) if attempt < MAX_RESOLVE_ATTEMPTS => {
                    debug!("Slot {coin_id} for {handle} was spent, fetching it again");
                    attempt += 1;
                    response = tokio::select! {
                        biased;
                        _ = &mut rollback => return Err(WalletError::Reorg.into()),
                        response = index.handle(handle) => response?,
                    };
                    continue;
                }
                Err(error) if !retried && retry_on_another_peer(&error) => {
                    let candidate = tokio::select! {
                        biased;
                        _ = &mut rollback => return Err(WalletError::Reorg.into()),
                        state = state.lock() => state.verification_peer(Some(selected)),
                    };
                    let Some(next) = candidate else {
                        return Err(error);
                    };
                    next
                }
                result => return result,
            },
            _ = &mut rollback => return Err(WalletError::Reorg.into()),
            Some(next) = alternate, if !retried => next,
        };
        backup = Some(next);
        tip = None;
    }
}

/// A peer may be unable to supply the chain data. Never retry a rejected mapping,
/// a rollback, an API error, or a slot already known to have been spent.
fn retry_on_another_peer(error: &XchandlesError) -> bool {
    match error {
        XchandlesError::Wallet(WalletError::Reorg) => false,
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
            XchandlesError::Wallet(WalletError::Reorg),
            XchandlesError::SlotSpent(id),
            XchandlesError::ConflictingSpend(id),
        ] {
            assert!(!retry_on_another_peer(&error));
        }
    }
}
