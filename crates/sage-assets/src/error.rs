use chia_wallet_sdk::prelude::*;
use thiserror::Error;

use crate::{ForbiddenAddress, ThumbnailError};

#[derive(Debug, Error)]
pub enum UriError {
    #[error("Failed to fetch NFT data: {0}")]
    Fetch(#[from] reqwest::Error),

    #[error("Missing or invalid content type")]
    InvalidContentType,

    #[error("Mime type mismatch, expected {expected} but found {found}")]
    MimeTypeMismatch { expected: String, found: String },

    #[error("Hash mismatch, expected {expected} but found {found}")]
    HashMismatch { expected: Bytes32, found: Bytes32 },

    #[error("No URIs provided")]
    NoUris,

    #[error("Timed out fetching NFT data")]
    Timeout,

    #[error("MintGarden archive served content that doesn't match the hash")]
    InvalidArchiveContent,

    #[error("Failed to create thumbnail: {0}")]
    Thumbnail(#[from] ThumbnailError),

    #[error("Invalid URL")]
    InvalidUrl,

    #[error("Download refused: {0}")]
    ForbiddenAddress(#[from] ForbiddenAddress),

    #[error("The file is larger than the {} MiB limit", .0 / (1024 * 1024))]
    TooLarge(usize),

    #[error("Invalid XCH/USD price response")]
    InvalidPriceResponse,
}

impl UriError {
    /// Whether the error is likely to go away if the request is retried later,
    /// such as a timeout, rate limit, or server error.
    pub fn is_transient(&self) -> bool {
        match self {
            Self::Fetch(error) => {
                error.is_timeout()
                    || error.status().is_some_and(|status| {
                        status == reqwest::StatusCode::TOO_MANY_REQUESTS || status.is_server_error()
                    })
            }
            Self::Timeout | Self::InvalidArchiveContent => true,
            // A refused address or an oversized file won't change by retrying soon, and retrying
            // them every batch would let a spam NFT keep the queue busy.
            Self::InvalidContentType
            | Self::MimeTypeMismatch { .. }
            | Self::HashMismatch { .. }
            | Self::NoUris
            | Self::Thumbnail(_)
            | Self::InvalidUrl
            | Self::ForbiddenAddress(_)
            | Self::TooLarge(_)
            | Self::InvalidPriceResponse => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refusals_are_not_transient() {
        let forbidden = ForbiddenAddress {
            host: "10.0.0.1".to_string(),
            ip: "10.0.0.1".parse().unwrap(),
        };

        assert!(!UriError::ForbiddenAddress(forbidden).is_transient());
        assert!(!UriError::TooLarge(1).is_transient());
        assert!(UriError::Timeout.is_transient());
    }
}
