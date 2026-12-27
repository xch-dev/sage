use std::{
    cmp::Reverse,
    collections::HashMap,
    net::IpAddr,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use chia_wallet_sdk::{chia::protocol::NewPeakWallet, prelude::*};
use itertools::Itertools;
use tokio::{task::JoinHandle, time::Instant};
use tracing::debug;

use crate::WalletPeer;

/// How many blocks a peer's claimed peak can be from the peak the peers agree on. A new peer
/// further behind than this isn't added, an existing one is disconnected, and only peers within
/// this of it (in either direction) are preferred for syncing and requests.
pub(super) const MAX_PEER_LAG: u32 = 3;

#[derive(Debug)]
pub struct PeerInfo {
    pub peer: WalletPeer,
    pub claimed_peak: u32,
    pub header_hash: Bytes32,
    /// Changes on a rollback, even when the replacement chain is longer.
    pub reorg_count: u64,
    /// When the peer last sent a new peak, or connected if it hasn't sent one since.
    pub last_peak_at: Instant,
    pub receive_message_task: JoinHandle<()>,
    pub user_managed: bool,
    /// Whether the peer announces the wallet's mempool transactions (CHIP-26). Nodes older than
    /// that don't, so the wallet would only see its transactions once they're confirmed.
    pub sends_mempool_updates: bool,
}

impl Drop for PeerInfo {
    fn drop(&mut self) {
        self.receive_message_task.abort();
    }
}

#[derive(Debug, Default)]
pub struct PeerState {
    /// Only this peer can supply the spends for the branch being synced.
    pub(crate) sync_peer: Option<IpAddr>,
    peers: HashMap<IpAddr, PeerInfo>,
    banned_peers: HashMap<IpAddr, u64>,
}

#[derive(Debug)]
pub(crate) struct VerificationPeer {
    pub peer: WalletPeer,
    pub height: u32,
    pub header_hash: Bytes32,
    reorg_count: u64,
}

impl PeerState {
    pub fn reset(&mut self) {
        self.sync_peer = None;
        self.peers.clear();
        self.banned_peers.clear();
    }

    /// The peak of the peer that ranks first, which is the highest claim among peers close to
    /// the agreed peak. A single peer claiming a higher peak than every other peer can't move it.
    pub fn peak(&self) -> Option<(u32, Bytes32)> {
        self.ranked_peers()
            .next()
            .map(|info| (info.claimed_peak, info.header_hash))
    }

    /// Choose at the time of each attempt. A peer that fell behind or switched
    /// forks must not verify a previous owner, even if the first peer disconnected.
    pub(crate) fn verification_peer(
        &self,
        previous: Option<&VerificationPeer>,
    ) -> Option<VerificationPeer> {
        let candidate = self
            .verification_candidates(previous)
            .find(|info| previous.is_none_or(|first| !first.peer.same_connection(&info.peer)))?;
        Some(VerificationPeer {
            peer: candidate.peer.clone(),
            height: candidate.claimed_peak,
            header_hash: candidate.header_hash,
            reorg_count: candidate.reorg_count,
        })
    }

    pub(crate) fn still_at_peak(&self, selected: &VerificationPeer) -> bool {
        self.verification_candidates(Some(selected)).any(|info| {
            selected.peer.same_connection(&info.peer) && selected.reorg_count == info.reorg_count
        })
    }

    fn verification_candidates(
        &self,
        previous: Option<&VerificationPeer>,
    ) -> impl Iterator<Item = &PeerInfo> {
        let peak = self.peak().filter(|&(height, hash)| {
            previous.is_none_or(|first| {
                height > first.height || (height == first.height && hash == first.header_hash)
            })
        });
        self.peers
            .values()
            .filter(move |info| Some((info.claimed_peak, info.header_hash)) == peak)
    }

    /// A height that at least half of the connected peers claim to have reached: the lower
    /// median of their claimed peaks. A peer's claim isn't verified, so this keeps any single
    /// peer from deciding which peers are behind, or which one to sync from. It's `None` with
    /// fewer than two peers, since one claim can't be checked against anything.
    fn agreed_peak(&self) -> Option<u32> {
        lower_median_peak(self.peers.values().map(|info| info.claimed_peak))
    }

    /// Auto-discovered peers that are more than [`MAX_PEER_LAG`] blocks behind the peak agreed
    /// on by every peer including a new one claiming `new_peak`. User-managed peers are left
    /// alone, since the user chose them.
    pub(super) fn peers_behind(&self, new_peak: u32) -> Vec<IpAddr> {
        let Some(agreed_peak) = lower_median_peak(
            self.peers
                .values()
                .map(|info| info.claimed_peak)
                .chain([new_peak]),
        ) else {
            return Vec::new();
        };

        self.peers
            .iter()
            .filter(|(_, info)| {
                !info.user_managed && is_too_far_behind(info.claimed_peak, agreed_peak)
            })
            .map(|(&ip, _)| ip)
            .collect()
    }

    pub(super) fn drop_lagging_peers(&mut self, height: u32, target: usize) {
        self.peers
            .retain(|_, info| info.user_managed || !is_too_far_behind(info.claimed_peak, height));

        // Even a one-block gap can last indefinitely. Rotate one automatic
        // connection if discovery would otherwise have no room to try another.
        if target > 0
            && self.peer_count() >= target
            && self.peers.values().all(|info| info.claimed_peak < height)
            && let Some((&ip, _)) = self
                .peers
                .iter()
                .filter(|(_, info)| !info.user_managed)
                .min_by_key(|(_, info)| info.claimed_peak)
        {
            self.remove_peer(ip);
        }
    }

    /// Whether a peer claiming `peak` is more than [`MAX_PEER_LAG`] blocks behind the peak the
    /// connected peers agree on.
    pub(super) fn is_behind(&self, peak: u32) -> bool {
        self.agreed_peak()
            .is_some_and(|agreed_peak| is_too_far_behind(peak, agreed_peak))
    }

    /// Every peer, best first: peers near the agreed peak before the rest, then the highest
    /// claimed peak first.
    fn ranked_peers(&self) -> impl Iterator<Item = &PeerInfo> {
        let agreed_peak = self.agreed_peak();
        self.peers.values().sorted_by_key(move |info| {
            Reverse((is_near(info.claimed_peak, agreed_peak), info.claimed_peak))
        })
    }

    pub fn peak_of(&self, ip: IpAddr) -> Option<(u32, Bytes32)> {
        self.peers
            .get(&ip)
            .map(|peer| (peer.claimed_peak, peer.header_hash))
    }

    pub fn peers(&self) -> Vec<WalletPeer> {
        self.peers.values().map(|info| info.peer.clone()).collect()
    }

    pub fn auto_discovered_peers(&self) -> Vec<WalletPeer> {
        self.peers
            .values()
            .filter(|info| !info.user_managed)
            .map(|info| info.peer.clone())
            .collect()
    }

    pub fn user_managed_peers(&self) -> Vec<WalletPeer> {
        self.peers
            .values()
            .filter(|info| info.user_managed)
            .map(|info| info.peer.clone())
            .collect()
    }

    pub fn peers_with_heights(&self) -> Vec<(WalletPeer, u32)> {
        self.peers
            .values()
            .map(|info| (info.peer.clone(), info.claimed_peak))
            .collect()
    }

    pub fn peer_count(&self) -> usize {
        self.peers.len()
    }

    pub fn is_connected(&self, ip: IpAddr) -> bool {
        self.peers.contains_key(&ip)
    }

    pub fn acquire_peer(&self) -> Option<WalletPeer> {
        self.peers_by_peak().next().cloned()
    }

    /// The peer to subscribe the wallet with. Only that peer announces the wallet's mempool
    /// transactions, so one that sends mempool updates is preferred among the peers near the
    /// agreed peak.
    pub fn acquire_sync_peer(&self) -> Option<WalletPeer> {
        self.sync_peer_at_least(0)
    }

    pub(super) fn sync_peer_at_least(&self, height: u32) -> Option<WalletPeer> {
        let agreed_peak = self.agreed_peak();

        self.peers
            .values()
            .filter(|info| info.claimed_peak >= height)
            .max_by_key(|info| {
                (
                    is_near(info.claimed_peak, agreed_peak),
                    info.sends_mempool_updates,
                    info.claimed_peak,
                )
            })
            .map(|info| info.peer.clone())
    }

    pub(super) fn set_sends_mempool_updates(&mut self, ip: IpAddr) {
        if let Some(info) = self.peers.get_mut(&ip) {
            info.sends_mempool_updates = true;
        }
    }

    /// Every peer, best first. See [`Self::ranked_peers`].
    pub fn peers_by_peak(&self) -> impl Iterator<Item = &WalletPeer> {
        self.ranked_peers().map(|info| &info.peer)
    }

    /// Auto-discovered peers that haven't sent a new peak within `max_silence`. A connection can
    /// die without closing, which leaves a peer connected that will never answer. User-managed
    /// peers are left alone, since the user chose them.
    pub fn silent_peers(&self, now: Instant, max_silence: Duration) -> Vec<IpAddr> {
        self.peers
            .iter()
            .filter(|(_, info)| {
                !info.user_managed
                    && now.saturating_duration_since(info.last_peak_at) >= max_silence
            })
            .map(|(&ip, _)| ip)
            .collect()
    }

    pub fn ban(&mut self, ip: IpAddr, duration: Duration, message: &str) {
        debug!("Banning peer {ip} ({duration:?}): {message}");

        let start = SystemTime::now();
        let since_the_epoch = start
            .duration_since(UNIX_EPOCH)
            .expect("Time went backwards");

        self.banned_peers
            .insert(ip, since_the_epoch.as_secs() + duration.as_secs());

        self.banned_peers
            .retain(|_, ban_until| *ban_until > since_the_epoch.as_secs());

        self.remove_peer(ip);
    }

    pub fn is_banned(&self, ip: IpAddr) -> bool {
        self.banned_peers.get(&ip).is_some_and(|ban_until| {
            let start = SystemTime::now();
            let since_the_epoch = start
                .duration_since(UNIX_EPOCH)
                .expect("Time went backwards");

            *ban_until > since_the_epoch.as_secs()
        })
    }

    /// Record a peak announcement and return the previous height if blocks
    /// were rolled back. A lookup already in progress must see that rollback
    /// even if the new peak has advanced by the time verification finishes.
    pub(crate) fn record_peak(&mut self, ip: IpAddr, peak: &NewPeakWallet) -> Option<u32> {
        let peer = self.peers.get_mut(&ip)?;
        let previous = peer.claimed_peak;
        let rolled_back = peak.fork_point_with_previous_peak < previous;
        if rolled_back {
            peer.reorg_count += 1;
        }
        self.update_peak(ip, peak.height, peak.header_hash);
        rolled_back.then_some(previous)
    }

    pub fn update_peak(&mut self, ip: IpAddr, height: u32, header_hash: Bytes32) {
        if let Some(peer) = self.peers.get_mut(&ip) {
            peer.claimed_peak = height;
            peer.header_hash = header_hash;
            peer.last_peak_at = Instant::now();
        }
    }

    pub fn peer(&self, ip: IpAddr) -> Option<&PeerInfo> {
        self.peers.get(&ip)
    }

    pub fn remove_peer(&mut self, ip: IpAddr) {
        self.peers.remove(&ip);
    }

    pub(super) fn add_peer(&mut self, state: PeerInfo) {
        self.peers.insert(state.peer.socket_addr().ip(), state);
    }

    #[cfg(test)]
    pub(crate) fn ip_for_peer(&self, peer: &WalletPeer) -> IpAddr {
        self.peers
            .iter()
            .find_map(|(ip, info)| info.peer.same_connection(peer).then_some(*ip))
            .unwrap()
    }

    /// Add local peers at the same peak in the requested order, regardless of the
    /// hash map's tie-breaking order.
    #[cfg(test)]
    pub(crate) fn with_peers_at_peak(peers: &[WalletPeer]) -> Self {
        let mut state = Self::default();
        for (i, peer) in peers.iter().enumerate() {
            state.add_peer_at(IpAddr::from([10, 0, 0, i as u8]), peer.clone());
        }
        for (info, peer) in state.peers.values_mut().zip(peers) {
            info.peer = peer.clone();
            info.claimed_peak = 10;
        }
        state
    }

    /// Adds a peer under an IP other than its connection's, since every local test peer
    /// connects on 127.0.0.1.
    #[cfg(test)]
    pub(crate) fn add_peer_at(&mut self, ip: IpAddr, peer: WalletPeer) {
        self.peers.insert(
            ip,
            PeerInfo {
                peer,
                claimed_peak: 0,
                header_hash: Bytes32::default(),
                reorg_count: 0,
                last_peak_at: Instant::now(),
                receive_message_task: tokio::spawn(async {}),
                user_managed: false,
                sends_mempool_updates: false,
            },
        );
    }

    pub fn banned_peers(&mut self) -> &HashMap<IpAddr, u64> {
        self.banned_peers.retain(|_, ban_until| {
            let start = SystemTime::now();
            let since_the_epoch = start
                .duration_since(UNIX_EPOCH)
                .expect("Time went backwards");

            *ban_until > since_the_epoch.as_secs()
        });
        &self.banned_peers
    }
}

/// Whether a claimed peak is more than [`MAX_PEER_LAG`] blocks behind the agreed peak.
fn is_too_far_behind(peak: u32, agreed_peak: u32) -> bool {
    peak.saturating_add(MAX_PEER_LAG) < agreed_peak
}

/// Whether a claimed peak is within [`MAX_PEER_LAG`] blocks of the agreed peak, in either
/// direction. Every peak is when there's no agreed peak.
fn is_near(peak: u32, agreed_peak: Option<u32>) -> bool {
    agreed_peak.is_none_or(|agreed_peak| peak.abs_diff(agreed_peak) <= MAX_PEER_LAG)
}

/// The lower median of the claimed peaks, or `None` with fewer than two.
fn lower_median_peak(claimed_peaks: impl Iterator<Item = u32>) -> Option<u32> {
    let claimed_peaks = claimed_peaks.sorted_unstable().collect_vec();

    if claimed_peaks.len() < 2 {
        return None;
    }

    Some(claimed_peaks[(claimed_peaks.len() - 1) / 2])
}

#[cfg(test)]
mod tests {
    use tokio::time::sleep;

    use crate::unresponsive_peer;

    use super::*;

    const MAX_SILENCE: Duration = Duration::from_mins(5);

    /// Adds a peer under the IP 10.0.0.`last_octet`. Its connection is on 127.0.0.1 regardless,
    /// since macOS only routes that loopback address.
    async fn add_peer(
        state: &mut PeerState,
        last_octet: u8,
        claimed_peak: u32,
        last_peak_at: Instant,
        user_managed: bool,
    ) -> anyhow::Result<IpAddr> {
        let ip = IpAddr::from([10, 0, 0, last_octet]);
        state.peers.insert(
            ip,
            PeerInfo {
                peer: unresponsive_peer().await?,
                claimed_peak,
                header_hash: Bytes32::default(),
                reorg_count: 0,
                last_peak_at,
                receive_message_task: tokio::spawn(async {}),
                user_managed,
                sends_mempool_updates: false,
            },
        );
        Ok(ip)
    }

    #[tokio::test]
    async fn peers_by_peak_orders_highest_peak_first() -> anyhow::Result<()> {
        let now = Instant::now();
        let mut state = PeerState::default();
        let lowest = add_peer(&mut state, 2, 100, now, false).await?;
        let highest = add_peer(&mut state, 3, 102, now, false).await?;
        let middle = add_peer(&mut state, 4, 101, now, false).await?;

        let addr = |ip| state.peer(ip).map(|info| info.peer.socket_addr());

        let addrs = state
            .peers_by_peak()
            .map(|peer| Some(peer.socket_addr()))
            .collect_vec();

        assert_eq!(addrs, [addr(highest), addr(middle), addr(lowest)]);

        Ok(())
    }

    #[tokio::test]
    async fn verification_rechecks_the_peak_and_current_connections() -> anyhow::Result<()> {
        let now = Instant::now();
        let mut state = PeerState::default();
        assert!(state.verification_peer(None).is_none());
        for i in 1..=3 {
            add_peer(&mut state, i, 100, now, false).await?;
        }
        add_peer(&mut state, 4, 200, now, false).await?;
        let primary = state.verification_peer(None).unwrap();
        assert_eq!(primary.height, 100);
        assert!(state.still_at_peak(&primary));
        assert!(primary.peer.same_connection(&state.acquire_peer().unwrap()));
        let alternate = state.verification_peer(Some(&primary)).unwrap();
        let first_ip = state.ip_for_peer(&primary.peer);
        let other_ip = state.ip_for_peer(&alternate.peer);
        state.remove_peer(other_ip);
        let replacement = state.verification_peer(Some(&primary)).unwrap();
        assert!(!replacement.peer.same_connection(&primary.peer));
        assert!(!replacement.peer.same_connection(&alternate.peer));

        state.update_peak(first_ip, 101, Bytes32::new([1; 32]));
        let advanced = state.verification_peer(None).unwrap();
        assert!(!state.still_at_peak(&replacement));
        assert!(state.verification_peer(Some(&advanced)).is_none());
        state.remove_peer(first_ip);
        // The remaining peer is now preferred but still a block behind.
        assert!(state.verification_peer(Some(&advanced)).is_none());
        Ok(())
    }

    #[tokio::test]
    async fn verification_never_retries_on_a_different_block_at_the_same_height()
    -> anyhow::Result<()> {
        let now = Instant::now();
        let mut state = PeerState::default();
        let first = add_peer(&mut state, 1, 100, now, false).await?;
        let second = add_peer(&mut state, 2, 100, now, false).await?;
        state.update_peak(second, 100, Bytes32::new([1; 32]));
        let primary = state.verification_peer(None).unwrap();
        assert!(state.verification_peer(Some(&primary)).is_none());
        let selected = state.ip_for_peer(&primary.peer);
        let second = if first == selected { second } else { first };
        state.remove_peer(selected);
        assert!(state.verification_peer(Some(&primary)).is_none());
        state.update_peak(second, 101, Bytes32::new([2; 32]));
        assert_eq!(state.verification_peer(Some(&primary)).unwrap().height, 101);
        Ok(())
    }

    #[tokio::test]
    async fn sync_skips_stale_peers_even_when_they_agree() -> anyhow::Result<()> {
        let mut state = PeerState::default();
        let now = Instant::now();
        let old = add_peer(&mut state, 1, 10, now, false).await?;
        let manual = add_peer(&mut state, 2, 10, now, true).await?;
        let near = add_peer(&mut state, 4, 19, now, false).await?;
        state.drop_lagging_peers(20, 2);
        assert!(!state.is_connected(near));
        assert!(state.sync_peer_at_least(20).is_none());
        let current = add_peer(&mut state, 3, 20, now, false).await?;
        assert_eq!(
            state.sync_peer_at_least(20).unwrap().socket_addr(),
            state.peer(current).unwrap().peer.socket_addr()
        );
        state.drop_lagging_peers(20, 2);
        assert!(!state.is_connected(old));
        assert!(state.is_connected(manual));
        assert!(state.is_connected(current));
        assert!(state.banned_peers().is_empty());
        Ok(())
    }

    #[tokio::test]
    async fn sync_peer_prefers_peers_that_send_mempool_updates() -> anyhow::Result<()> {
        let now = Instant::now();
        let mut state = PeerState::default();
        let addr = |state: &PeerState, ip| state.peer(ip).map(|info| info.peer.socket_addr());
        let sync_addr = |state: &PeerState| state.acquire_sync_peer().map(|p| p.socket_addr());

        // Without any that send mempool updates, the highest peak wins. The agreed peak is the
        // lower median, 30.
        let old = add_peer(&mut state, 2, 31, now, false).await?;
        let older = add_peer(&mut state, 3, 25, now, false).await?;
        add_peer(&mut state, 4, 30, now, false).await?;
        add_peer(&mut state, 5, 30, now, false).await?;
        assert_eq!(state.agreed_peak(), Some(30));
        assert_eq!(sync_addr(&state), addr(&state, old));

        // One that's too far behind isn't preferred.
        state.set_sends_mempool_updates(older);
        assert_eq!(sync_addr(&state), addr(&state, old));

        // One a few blocks behind is.
        let new = add_peer(&mut state, 6, 30 - MAX_PEER_LAG, now, false).await?;
        state.set_sends_mempool_updates(new);
        assert_eq!(sync_addr(&state), addr(&state, new));

        // Among those, the highest peak wins.
        let newer = add_peer(&mut state, 7, 29, now, false).await?;
        state.set_sends_mempool_updates(newer);
        assert_eq!(sync_addr(&state), addr(&state, newer));

        Ok(())
    }

    #[test]
    fn lower_median_peak_needs_two_claims() {
        assert_eq!(lower_median_peak([].into_iter()), None);
        assert_eq!(lower_median_peak([100].into_iter()), None);
        assert_eq!(lower_median_peak([100, u32::MAX].into_iter()), Some(100));
        assert_eq!(
            lower_median_peak([u32::MAX, 90, 100].into_iter()),
            Some(100)
        );
        assert_eq!(
            lower_median_peak([100, 101, 99, 100].into_iter()),
            Some(100)
        );
        assert_eq!(
            lower_median_peak([u32::MAX, u32::MAX, 100, 100, 100].into_iter()),
            Some(100)
        );
    }

    #[tokio::test]
    async fn one_high_claim_does_not_get_other_peers_dropped() -> anyhow::Result<()> {
        let now = Instant::now();
        let mut state = PeerState::default();
        add_peer(&mut state, 2, 100, now, false).await?;
        add_peer(&mut state, 3, 99, now, false).await?;
        add_peer(&mut state, 4, 101, now, false).await?;

        // A newcomer's claim alone doesn't make the peers that agree with each other behind.
        assert!(state.peers_behind(u32::MAX).is_empty());

        // Nor does a newcomer that's really ahead, if the others haven't caught up yet. They
        // keep sending peaks, or are dropped once they go silent.
        assert!(state.peers_behind(110).is_empty());

        Ok(())
    }

    #[tokio::test]
    async fn peers_behind_the_agreed_peak_are_dropped_unless_user_managed() -> anyhow::Result<()> {
        let now = Instant::now();
        let mut state = PeerState::default();
        add_peer(&mut state, 2, 100, now, false).await?;
        add_peer(&mut state, 3, 100, now, false).await?;
        add_peer(&mut state, 4, 100, now, false).await?;
        let behind = add_peer(&mut state, 5, 100 - MAX_PEER_LAG - 1, now, false).await?;
        add_peer(&mut state, 6, 100 - MAX_PEER_LAG - 1, now, true).await?;
        add_peer(&mut state, 7, 100 - MAX_PEER_LAG, now, false).await?;

        // With the newcomer, the agreed peak is 100. Only the auto-discovered peer more than
        // `MAX_PEER_LAG` behind it is dropped.
        assert_eq!(state.peers_behind(100), [behind]);

        Ok(())
    }

    #[tokio::test]
    async fn the_newcomer_counts_towards_the_agreed_peak() -> anyhow::Result<()> {
        let now = Instant::now();
        let mut state = PeerState::default();
        let behind = add_peer(&mut state, 2, 90, now, false).await?;
        add_peer(&mut state, 3, 100, now, false).await?;

        // Without the newcomer, the agreed peak would be 90.
        assert_eq!(state.peers_behind(100), [behind]);

        Ok(())
    }

    #[tokio::test]
    async fn newcomers_are_compared_with_the_agreed_peak() -> anyhow::Result<()> {
        let now = Instant::now();
        let mut state = PeerState::default();

        // One existing peer's claim can't be checked, so it doesn't keep newcomers out.
        add_peer(&mut state, 2, u32::MAX, now, false).await?;
        assert!(!state.is_behind(100));

        // Once a second peer agrees on a lower peak, the high claim no longer counts.
        add_peer(&mut state, 3, 100, now, false).await?;
        assert!(!state.is_behind(100 - MAX_PEER_LAG));
        assert!(state.is_behind(100 - MAX_PEER_LAG - 1));

        Ok(())
    }

    #[tokio::test]
    async fn high_claims_are_not_preferred_for_syncing_or_requests() -> anyhow::Result<()> {
        let now = Instant::now();
        let mut state = PeerState::default();
        let honest = add_peer(&mut state, 2, 100, now, false).await?;
        add_peer(&mut state, 3, 99, now, false).await?;
        let liar = add_peer(&mut state, 4, 100, now, false).await?;

        // A peer that joined honestly and later claims a high peak isn't trusted either.
        state.set_sends_mempool_updates(liar);
        state.update_peak(liar, u32::MAX, Bytes32::default());

        let addr = |ip| state.peer(ip).map(|info| info.peer.socket_addr());
        assert_eq!(
            state.acquire_sync_peer().map(|p| p.socket_addr()),
            addr(honest)
        );
        assert_eq!(state.acquire_peer().map(|p| p.socket_addr()), addr(honest));
        assert_eq!(state.peak().map(|(height, _)| height), Some(100));
        assert_eq!(
            state.peers_by_peak().last().map(WalletPeer::socket_addr),
            addr(liar)
        );

        Ok(())
    }

    // These tests check silence at a later time rather than backdating peaks, since subtracting
    // from an `Instant` panics when the machine booted recently.

    #[tokio::test]
    async fn peer_that_stops_sending_peaks_is_silent() -> anyhow::Result<()> {
        let start = Instant::now();
        let mut state = PeerState::default();
        let silent = add_peer(&mut state, 2, 100, start, false).await?;
        add_peer(&mut state, 3, 100, start + MAX_SILENCE / 2, false).await?;

        assert_eq!(
            state.silent_peers(start + MAX_SILENCE, MAX_SILENCE),
            [silent]
        );

        Ok(())
    }

    #[tokio::test]
    async fn user_managed_peers_are_never_silent() -> anyhow::Result<()> {
        let start = Instant::now();
        let mut state = PeerState::default();
        add_peer(&mut state, 2, 100, start, true).await?;

        assert!(
            state
                .silent_peers(start + MAX_SILENCE, MAX_SILENCE)
                .is_empty()
        );

        Ok(())
    }

    #[tokio::test]
    async fn new_peak_refreshes_a_peer() -> anyhow::Result<()> {
        let start = Instant::now();
        let mut state = PeerState::default();
        let ip = add_peer(&mut state, 2, 100, start, false).await?;
        assert_eq!(state.silent_peers(start + MAX_SILENCE, MAX_SILENCE), [ip]);

        sleep(Duration::from_millis(10)).await;
        state.update_peak(ip, 101, Bytes32::default());

        assert!(
            state
                .silent_peers(start + MAX_SILENCE, MAX_SILENCE)
                .is_empty()
        );

        Ok(())
    }
}
