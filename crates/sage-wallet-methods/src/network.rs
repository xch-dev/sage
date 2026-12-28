use sage_api::{GetNetwork, GetNetworkResponse, NetworkKind};
use sage_auth::Gate;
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

/// What XCH is called on the network in use, for the amounts the user is shown.
pub(crate) async fn xch_ticker(gate: &Gate) -> String {
    match gate.lookups().get_network(GetNetwork {}).await {
        Ok(current) => current.network.ticker,
        Err(_) => "XCH".to_string(),
    }
}
