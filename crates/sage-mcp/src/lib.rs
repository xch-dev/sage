//! An MCP server that lets agents read the wallet. Every tool call goes through a
//! [`sage_auth::Gate`] session for the agent that made it.

mod agent;
mod caller;
mod schema;
mod server;
mod store;
#[cfg(test)]
mod test_utils;
mod token;
mod tools;

pub use agent::*;
pub use server::*;
pub use store::*;
pub use token::*;
pub use tools::*;

pub(crate) use caller::*;
pub(crate) use schema::*;
#[cfg(test)]
pub(crate) use test_utils::*;
