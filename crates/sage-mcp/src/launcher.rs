//! `sage --mcp`, for MCP clients that start their servers as programs. It answers over stdio, and
//! passes each call to the running Sage over a private socket once both have proved who they are.

mod client;
mod endpoint;
mod handshake;
mod message;
mod server;

pub use client::*;
pub use endpoint::*;

pub(crate) use handshake::*;
pub(crate) use message::*;
pub(crate) use server::*;
