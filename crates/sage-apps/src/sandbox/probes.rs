mod isolation;
mod network;
mod persistence;
mod poll;

// How long a probe waits for its test webviews to report. On a loaded machine (particularly
// Linux, with a WebKitGTK process per context) test webviews can take several seconds to report
// while the wallet is starting up. Polling returns as soon as every report is in, so this only
// changes when a probe gives up, never what it must observe to pass.
//
// The network probe apps spend up to 12 s on the allowed fetch and 5 s on the blocked one, and
// both must report inside this window.
pub(super) const PROBE_TIMEOUT_MS: i64 = 30_000;

pub(super) use isolation::*;
pub(super) use network::*;
pub(super) use persistence::*;
