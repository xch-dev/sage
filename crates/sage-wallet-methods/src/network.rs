use sage_api::{GetNetworkResponse, NetworkKind};
use serde::Serialize;
use specta::Type;

/// The network in use, as apps and agents see it.
#[derive(Debug, Clone, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct EnvironmentGetNetworkResult {
    pub name: String,
    pub network_id: String,
    pub kind: NetworkKind,
    pub ticker: String,
    pub prefix: String,
    pub precision: u8,
}

impl From<GetNetworkResponse> for EnvironmentGetNetworkResult {
    fn from(current: GetNetworkResponse) -> Self {
        let network = current.network;
        Self {
            network_id: network.network_id(),
            prefix: network.prefix(),
            name: network.name,
            kind: current.kind,
            ticker: network.ticker,
            precision: network.precision,
        }
    }
}
