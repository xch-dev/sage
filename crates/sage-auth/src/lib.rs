//! One permission layer for Apps, MCP and RPC callers. A transport reaches the wallet only
//! through a [`Gate`] session. RPC acts as the owner unless the user limits it.
//! The UI's own Tauri commands stay outside it.
//!
//! To add an endpoint, give it a row in `policy.rs` and list its request's fields in `request.rs`.
//! Use owner-only if unsure. Never add an operation to an existing capability unless it returns
//! data that capability already gives.

mod access_level;
mod approval;
mod caller;
mod capability;
mod error;
mod gate;
mod permission_set;
mod policy;
mod request;
mod rules;
#[cfg(test)]
mod test_utils;

pub use access_level::*;
pub use approval::*;
pub use caller::*;
pub use capability::*;
pub use error::*;
pub use gate::*;
pub use permission_set::*;
pub use policy::*;
pub use request::*;

use rules::*;
#[cfg(test)]
use test_utils::*;
