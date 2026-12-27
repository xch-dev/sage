//! The wallet methods Sage offers to apps and agents: what each accepts, what the user is asked to
//! approve, and what it returns. Every call goes through a [`sage_auth::Gate`].

mod approval;
mod call;
mod error;
mod method;
mod methods;
mod network;
mod params;

pub use approval::*;
pub use call::*;
pub use error::*;
pub use method::*;
pub use methods::*;
pub use network::*;
pub use params::*;
