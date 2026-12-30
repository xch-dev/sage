use std::time::Duration;

use itertools::Itertools;
use sage_api::{
    AddPeer, AddPeerResponse, GetNetwork, GetNetworkResponse, GetNetworks, GetNetworksResponse,
    GetPeers, GetPeersResponse, GetSelectedTheme, GetSelectedThemeResponse, NetworkKind,
    PeerRecord, RemovePeer, RemovePeerResponse, SetChangeAddress, SetChangeAddressResponse,
    SetDeltaSync, SetDeltaSyncOverride, SetDeltaSyncOverrideResponse, SetDeltaSyncResponse,
    SetDiscoverPeers, SetDiscoverPeersResponse, SetMempoolDiscovery, SetMempoolDiscoveryResponse,
    SetNetwork, SetNetworkOverride, SetNetworkOverrideResponse, SetNetworkResponse,
    SetSelectedTheme, SetSelectedThemeResponse, SetTargetPeers, SetTargetPeersResponse,
    SetTransactionExpiration, SetTransactionExpirationResponse,
};
use sage_config::{MAINNET, MIN_TRANSACTION_EXPIRATION, RpcAccess, TESTNET11, WalletKind};
use sage_wallet::SyncCommand;
use tracing::Level;

use crate::{Error, Result, Sage};

impl Sage {
    pub async fn get_peers(&self, _req: GetPeers) -> Result<GetPeersResponse> {
        let peer_state = self.peer_state.lock().await;

        Ok(GetPeersResponse {
            peers: peer_state
                .peers_with_heights()
                .into_iter()
                .sorted_by_key(|info| info.0.socket_addr().ip())
                .map(|info| {
                    let ip = info.0.socket_addr().ip();
                    PeerRecord {
                        ip_addr: ip.to_string(),
                        port: info.0.socket_addr().port(),
                        peak_height: info.1,
                        user_managed: peer_state.peer(ip).is_some_and(|p| p.user_managed),
                    }
                })
                .collect(),
        })
    }

    pub async fn remove_peer(&self, req: RemovePeer) -> Result<RemovePeerResponse> {
        let mut peer_state = self.peer_state.lock().await;

        let ip = req.ip.parse()?;

        if req.ban {
            peer_state.ban(ip, Duration::from_hours(1), "manually banned");
        } else {
            peer_state.remove_peer(ip);
        }

        Ok(RemovePeerResponse {})
    }

    pub async fn add_peer(&self, req: AddPeer) -> Result<AddPeerResponse> {
        self.command_sender
            .send(SyncCommand::ConnectPeer {
                ip: req.ip.parse()?,
                user_managed: true,
            })
            .await?;

        Ok(AddPeerResponse {})
    }

    pub async fn set_discover_peers(
        &mut self,
        req: SetDiscoverPeers,
    ) -> Result<SetDiscoverPeersResponse> {
        if self.config.network.discover_peers != req.discover_peers {
            self.config.network.discover_peers = req.discover_peers;
            self.save_config()?;
            self.command_sender
                .send(SyncCommand::SetDiscoverPeers(req.discover_peers))
                .await?;
        }

        Ok(SetDiscoverPeersResponse {})
    }

    pub async fn set_mempool_discovery(
        &mut self,
        req: SetMempoolDiscovery,
    ) -> Result<SetMempoolDiscoveryResponse> {
        if self.config.network.mempool_discovery != req.mempool_discovery {
            self.config.network.mempool_discovery = req.mempool_discovery;
            self.save_config()?;
            self.command_sender
                .send(SyncCommand::SetMempoolDiscovery(req.mempool_discovery))
                .await?;
        }

        Ok(SetMempoolDiscoveryResponse {})
    }

    pub async fn set_target_peers(
        &mut self,
        req: SetTargetPeers,
    ) -> Result<SetTargetPeersResponse> {
        self.config.network.target_peers = req.target_peers;
        self.save_config()?;
        self.command_sender
            .send(SyncCommand::SetTargetPeers(req.target_peers as usize))
            .await?;

        Ok(SetTargetPeersResponse {})
    }

    pub async fn set_network(&mut self, req: SetNetwork) -> Result<SetNetworkResponse> {
        if self.network_list.by_name(&req.name).is_none() {
            return Err(Error::UnknownNetwork);
        }

        self.config.network.default_network.clone_from(&req.name);
        self.save_config()?;
        self.switch_wallet().await?;
        self.setup_peers().await?;
        Ok(SetNetworkResponse {})
    }

    pub async fn set_network_override(
        &mut self,
        req: SetNetworkOverride,
    ) -> Result<SetNetworkOverrideResponse> {
        if let Some(name) = &req.name
            && self.network_list.by_name(name).is_none()
        {
            return Err(Error::UnknownNetwork);
        }

        let config = self
            .wallet_config
            .wallets
            .iter_mut()
            .find(|w| w.fingerprint == req.fingerprint)
            .ok_or(Error::UnknownFingerprint)?;

        if matches!(config.kind, WalletKind::Vault { .. }) && config.network != req.name {
            return Err(Error::VaultNetwork);
        }

        config.network = req.name;

        self.save_config()?;
        self.switch_wallet().await?;
        self.setup_peers().await?;

        Ok(SetNetworkOverrideResponse {})
    }

    pub fn get_networks(&self, _req: GetNetworks) -> Result<GetNetworksResponse> {
        Ok(self.network_list.clone())
    }

    pub fn get_network(&self, _req: GetNetwork) -> Result<GetNetworkResponse> {
        let network = self.network();

        Ok(GetNetworkResponse {
            network: network.clone(),
            kind: if network.genesis_challenge == MAINNET.genesis_challenge {
                NetworkKind::Mainnet
            } else if network.genesis_challenge == TESTNET11.genesis_challenge {
                NetworkKind::Testnet
            } else {
                NetworkKind::Unknown
            },
        })
    }

    pub fn set_delta_sync(&mut self, req: SetDeltaSync) -> Result<SetDeltaSyncResponse> {
        self.wallet_config.defaults.delta_sync = req.delta_sync;
        self.save_config()?;
        Ok(SetDeltaSyncResponse {})
    }

    pub fn set_delta_sync_override(
        &mut self,
        req: SetDeltaSyncOverride,
    ) -> Result<SetDeltaSyncOverrideResponse> {
        let Some(wallet_config) = self
            .wallet_config
            .wallets
            .iter_mut()
            .find(|w| w.fingerprint == req.fingerprint)
        else {
            return Err(Error::UnknownFingerprint);
        };
        wallet_config.delta_sync = req.delta_sync;
        self.save_config()?;
        Ok(SetDeltaSyncOverrideResponse {})
    }

    pub fn get_selected_theme(&self, _req: GetSelectedTheme) -> Result<GetSelectedThemeResponse> {
        Ok(GetSelectedThemeResponse {
            theme: self.config.global.theme.clone(),
        })
    }

    pub fn set_selected_theme(
        &mut self,
        req: SetSelectedTheme,
    ) -> Result<SetSelectedThemeResponse> {
        if self.config.global.theme != req.theme {
            self.config.global.theme = req.theme;
            self.save_config()?;
        }
        Ok(SetSelectedThemeResponse {})
    }

    pub async fn set_change_address(
        &mut self,
        req: SetChangeAddress,
    ) -> Result<SetChangeAddressResponse> {
        let Some(wallet_config) = self
            .wallet_config
            .wallets
            .iter_mut()
            .find(|w| w.fingerprint == req.fingerprint)
        else {
            return Err(Error::UnknownFingerprint);
        };

        if req.change_address.is_some() && matches!(wallet_config.kind, WalletKind::Vault { .. }) {
            return Err(Error::VaultChangeAddress);
        }

        wallet_config.change_address = req.change_address;
        self.save_config()?;
        self.switch_wallet().await?;
        Ok(SetChangeAddressResponse {})
    }

    pub fn set_transaction_expiration(
        &mut self,
        req: SetTransactionExpiration,
    ) -> Result<SetTransactionExpirationResponse> {
        if req.seconds > 0 && req.seconds < MIN_TRANSACTION_EXPIRATION {
            return Err(Error::TransactionExpirationTooShort(
                MIN_TRANSACTION_EXPIRATION,
            ));
        }

        self.wallet_config.defaults.transaction_expiration = req.seconds;
        self.save_config()?;

        // The wallet reads the setting whenever it creates a transaction, so it doesn't need to
        // be reloaded.
        if let Some(wallet) = &self.wallet {
            wallet.set_transaction_expiration(req.seconds);
        }

        Ok(SetTransactionExpirationResponse {})
    }

    /// Sets the log level. The logger is set up when Sage starts, so it applies after a restart.
    pub fn set_log_level(&mut self, level: &str) -> Result<()> {
        let level: Level = level.parse()?;
        self.config.global.log_level = level.to_string();
        self.save_config()
    }

    /// Sets the RPC server's port. A running server keeps its port until it's restarted.
    pub fn set_rpc_port(&mut self, port: u16) -> Result<()> {
        if port == 0 {
            return Err(Error::InvalidRpcPort);
        }

        self.config.rpc.port = port;
        self.save_config()
    }

    /// Sets what RPC clients can do. It applies to a running server's next request.
    pub fn set_rpc_access(&mut self, access: RpcAccess) -> Result<()> {
        let previous = std::mem::replace(&mut self.config.rpc.access, access);
        // Only this file, so that a failure can't leave the new setting on disk.
        self.save_app_config()
            .inspect_err(|_| self.config.rpc.access = previous)
    }
}
