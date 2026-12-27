use std::time::Duration;

use chia_wallet_sdk::prelude::*;
use tokio::time::{Instant, timeout};
use tracing::debug;

use crate::{
    ChainTip, Handle, VerifiedHandle, WalletError, WalletPeer, XchandlesError, XchandlesIndex,
    verify_handle,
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

/// Verify against the preferred peer, trying one other peer at the same peak if the
/// first can't answer. Fetch the index entry before querying peers, and again only
/// if a neighboring registration or update has spent its slot.
pub async fn resolve_handle<'a, F>(
    index: &impl XchandlesIndex,
    peers: &'a [WalletPeer],
    genesis_challenge: Bytes32,
    registry_launcher_id: Bytes32,
    handle: &Handle,
    chain_tip: impl Fn(&'a WalletPeer) -> F,
) -> Result<VerifiedHandle, XchandlesError>
where
    F: Future<Output = Result<ChainTip, WalletError>> + Send,
{
    let (mut peer, others) = peers.split_first().ok_or(XchandlesError::NoPeers)?;
    let mut alternate = others.first();
    let deadline = Instant::now() + RESOLVE_TIMEOUT;
    let mut response = index.handle(handle).await?;
    let mut tip = None;
    let mut attempt = 1;

    loop {
        let check = async {
            let tip = match tip {
                Some(tip) => tip,
                None => *tip.insert(chain_tip(peer).await?),
            };
            verify_handle(
                peer,
                genesis_challenge,
                registry_launcher_id,
                handle,
                &response,
                tip,
            )
            .await
        };

        // A single puzzle request can take the full lookup timeout. Leave time for
        // the alternate, without cutting short a lookup with only one peer.
        let result = if alternate.is_some() {
            let remaining = deadline.saturating_duration_since(Instant::now());
            timeout(remaining / 2, check)
                .await
                .unwrap_or(Err(XchandlesError::Timeout))
        } else {
            check.await
        };

        match result {
            Err(XchandlesError::SlotSpent(coin_id)) if attempt < MAX_RESOLVE_ATTEMPTS => {
                debug!("Slot {coin_id} for {handle} was spent, fetching it again");
                attempt += 1;
                response = index.handle(handle).await?;
            }
            Err(error)
                if retry_on_another_peer(&error)
                    && let Some(next) = alternate.take() =>
            {
                peer = next;
                tip = None;
            }
            result => return result,
        }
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
        XchandlesError::Timeout
        | XchandlesError::SlotNotFound(_)
        | XchandlesError::ResolvedSingletonNotFound(_) => true,
        _ => false,
    }
}
