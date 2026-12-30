//! Submits offers to a [Splash](https://github.com/dexie-space/splash) node, which broadcasts
//! them to everyone on its network. The node's `--listen-offer-submission` API takes a POST of
//! `{"offer":"offer1..."}`, and answers `{"success":true}` once it has queued the offer, or
//! `{"success":false,"error":"..."}` if it refused it. Both have the status 200.
//!
//! Splash 0.3.0 and newer also take partial offers, which start with `partial1`. Older versions
//! refuse anything that doesn't start with `offer1`.

use std::{mem, net::IpAddr, time::Duration};

use reqwest::{Client, Response, StatusCode, Url, redirect::Policy};
use sage_api::{
    Amount, AssetKind, GetNetwork, GetOffer, NetworkKind, OfferAsset, OfferKind, OfferRecordStatus,
    SetSplashNodeUrl, SetSplashNodeUrlResponse, SubmitOfferToSplash, SubmitOfferToSplashResponse,
};
use sage_config::DEFAULT_SPLASH_NODE_URL;
use serde::Deserialize;
use serde_json::json;
use thiserror::Error;

use crate::{Deadline, Result, Sage, is_hidden, parse_coin_id};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);

/// The most of a response that's read. A Splash node's is far smaller.
const MAX_RESPONSE_SIZE: usize = 16 * 1024;

/// The most characters of the node's own error message that are shown.
const MAX_REASON_LENGTH: usize = 200;

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum SplashError {
    #[error("Invalid Splash node URL: {0}")]
    InvalidUrl(&'static str),

    #[error(
        "Splash only has a mainnet and a testnet network, so this network's offers can't be submitted"
    )]
    UnsupportedNetwork,

    #[error("The partial offer's terms aren't known yet. Import its offer string first.")]
    UnknownTerms,

    #[error("None of what's left of the partial offer can be taken right now")]
    NothingToFill,

    #[error("The offer doesn't request anything, so anyone on Splash could take it for free")]
    NothingRequested,

    #[error("Only active offers can be submitted to Splash")]
    OfferNotActive,

    #[error("The offer has expired, so nobody can take it anymore")]
    OfferExpired,

    #[error(
        "Couldn't connect to the Splash node at {0}. Check the address, and that the node was started with --listen-offer-submission and accepts connections from this device."
    )]
    Unreachable(String),

    #[error(
        "The Splash node didn't answer, so it may or may not have received the offer. It's safe to submit it again."
    )]
    NoAnswer,

    #[error("The Splash node tried to redirect to another address, so the offer wasn't accepted")]
    Redirected,

    #[error("The server's response wasn't a Splash node's (HTTP status {0}). Check the address.")]
    UnexpectedResponse(u16),

    #[error("The Splash node refused the offer: {0}")]
    Refused(String),

    #[error(
        "The Splash node refused the partial offer: {0}. If it's older than Splash 0.3.0, update it and submit the offer again."
    )]
    PartialRefused(String),
}

impl SplashError {
    /// Whether the problem is with the node, so that it would fail for any offer, rather than with
    /// the request or the offer. A batch of offers stops at one of these.
    pub fn is_node_failure(&self) -> bool {
        match self {
            Self::Unreachable(..)
            | Self::NoAnswer
            | Self::Redirected
            | Self::UnexpectedResponse(..) => true,
            Self::InvalidUrl(..)
            | Self::UnsupportedNetwork
            | Self::UnknownTerms
            | Self::NothingToFill
            | Self::NothingRequested
            | Self::OfferNotActive
            | Self::OfferExpired
            | Self::Refused(..)
            | Self::PartialRefused(..) => false,
        }
    }
}

type SplashResult<T> = std::result::Result<T, SplashError>;

#[derive(Deserialize)]
struct SplashResponse {
    success: bool,
    error: Option<String>,
}

impl Sage {
    pub fn set_splash_node_url(
        &mut self,
        req: SetSplashNodeUrl,
    ) -> Result<SetSplashNodeUrlResponse> {
        let url = match req.url {
            Some(url) => display_url(&parse_node_url(&url)?),
            None => DEFAULT_SPLASH_NODE_URL.to_string(),
        };

        let previous = mem::replace(&mut self.config.network.splash_node_url, url.clone());

        if let Err(error) = self.save_app_config() {
            self.config.network.splash_node_url = previous;
            return Err(error);
        }

        Ok(SetSplashNodeUrlResponse { url })
    }

    /// Sends a saved offer to the Splash node, if it's one that others can take. The offer comes
    /// from the wallet's current network, but the node doesn't say which network it's on.
    pub async fn submit_offer_to_splash(
        &self,
        req: SubmitOfferToSplash,
    ) -> Result<SubmitOfferToSplashResponse> {
        let node_url = parse_node_url(&req.node_url)?;

        match self.get_network(GetNetwork {})?.kind {
            NetworkKind::Mainnet | NetworkKind::Testnet => {}
            NetworkKind::Unknown => return Err(SplashError::UnsupportedNetwork.into()),
        }

        let record = self
            .get_offer(GetOffer {
                offer_id: req.offer_id,
            })
            .await?
            .offer;

        check_status(record.status)?;

        match &record.summary.partial {
            // One that was found on chain has no offer string to send, and may request something
            // else than its memos claim.
            Some(partial) if !partial.is_verified || record.offer.is_empty() => {
                return Err(SplashError::UnknownTerms.into());
            }
            None if !record.summary.taker.iter().any(has_value) => {
                return Err(SplashError::NothingRequested.into());
            }
            _ => {}
        }

        // What's left can be too little for a fill, or in a coin that isn't synced again yet.
        if let Some(partial) = &record.summary.partial
            && (partial
                .remaining_requested_amount
                .as_ref()
                .is_none_or(|amount| *amount == Amount::u64(0))
                || !self.is_unspent(partial.coin_id.as_deref()).await?)
        {
            return Err(SplashError::NothingToFill.into());
        }

        // The saved status is updated in the background, so it can still be active.
        let deadline = Deadline {
            height: record.summary.expiration_height,
            timestamp: record.summary.expiration_timestamp,
        };

        if self.deadline_has_passed(deadline).await {
            return Err(SplashError::OfferExpired.into());
        }

        post_offer(node_url, &record.offer, REQUEST_TIMEOUT)
            .await
            .map_err(|error| match error {
                SplashError::Refused(reason) if record.kind == OfferKind::Partial => {
                    SplashError::PartialRefused(reason.trim_end_matches('.').to_string())
                }
                error => error,
            })?;

        Ok(SubmitOfferToSplashResponse {})
    }

    /// Whether the coin of a partial offer is on chain and unspent. While the wallet reads the
    /// offer's spends again, such as in a resync, the offer goes back to a coin that's spent.
    async fn is_unspent(&self, coin_id: Option<&str>) -> Result<bool> {
        let Some(coin_id) = coin_id else {
            return Ok(false);
        };

        let coin_id = parse_coin_id(coin_id.to_string())?;
        let heights = self.wallet()?.db.coin_heights_by_ids(&[coin_id]).await?;

        Ok(heights
            .get(&coin_id)
            .is_some_and(|coin| coin.created_height.is_some() && coin.spent_height.is_none()))
    }
}

fn check_status(status: OfferRecordStatus) -> SplashResult<()> {
    match status {
        OfferRecordStatus::Active => Ok(()),
        OfferRecordStatus::Expired => Err(SplashError::OfferExpired),
        OfferRecordStatus::Pending
        | OfferRecordStatus::Completed
        | OfferRecordStatus::Cancelled => Err(SplashError::OfferNotActive),
    }
}

/// Whether a requested asset is worth anything. An offer can request zero of a CAT, but the amount
/// of a requested NFT or option isn't saved.
fn has_value(requested: &OfferAsset) -> bool {
    match requested.asset.kind {
        AssetKind::Token => requested.amount != Amount::u64(0),
        AssetKind::Nft | AssetKind::Did | AssetKind::Option => true,
    }
}

/// Parses the address of a Splash node. One with a username, password, query or fragment is
/// refused, since Splash doesn't use them, and the address is shown and saved as plain text.
fn parse_node_url(url: &str) -> SplashResult<Url> {
    let url = url.trim();

    // Without this, `localhost:4000` would be parsed as a URL with the scheme `localhost`.
    let has_scheme = url
        .split_once("://")
        .is_some_and(|(scheme, _)| matches!(&*scheme.to_ascii_lowercase(), "http" | "https"));

    if !has_scheme {
        return Err(SplashError::InvalidUrl(
            "it must start with http:// or https://",
        ));
    }

    let url = Url::parse(url).map_err(|_| SplashError::InvalidUrl("it isn't a valid address"))?;

    if !url.username().is_empty() || url.password().is_some() {
        return Err(SplashError::InvalidUrl(
            "it can't include a username or password",
        ));
    }

    if url.query().is_some() || url.fragment().is_some() {
        return Err(SplashError::InvalidUrl("it can't include a ? or #"));
    }

    Ok(url)
}

/// The address without the slash that parsing adds after the host.
fn display_url(url: &Url) -> String {
    let text = url.as_str();
    match url.path() {
        "/" => text.trim_end_matches('/').to_string(),
        _ => text.to_string(),
    }
}

fn is_this_device(url: &Url) -> bool {
    let host = url.host_str().unwrap_or_default();
    host == "localhost"
        || host
            .trim_matches(['[', ']'])
            .parse()
            .is_ok_and(|ip: IpAddr| ip.is_loopback())
}

/// Posts the offer to the node and nowhere else: a redirect isn't followed, and a node on this
/// device is never reached through a proxy. Errors never include the offer.
async fn post_offer(url: Url, offer: &str, timeout: Duration) -> SplashResult<()> {
    let unreachable = || SplashError::Unreachable(display_url(&url));

    let mut client = Client::builder()
        .redirect(Policy::none())
        .connect_timeout(CONNECT_TIMEOUT)
        .timeout(timeout);

    if is_this_device(&url) {
        client = client.no_proxy();
    }

    let response = client
        .build()
        .map_err(|_| unreachable())?
        .post(url.clone())
        .json(&json!({ "offer": offer }))
        .send()
        .await
        .map_err(|error| {
            if error.is_connect() {
                unreachable()
            } else {
                SplashError::NoAnswer
            }
        })?;

    let status = response.status();

    if status.is_redirection() {
        return Err(SplashError::Redirected);
    }

    // Splash refuses an offer with this status too, so any other is from something in front of it.
    if status != StatusCode::OK {
        return Err(SplashError::UnexpectedResponse(status.as_u16()));
    }

    let body = read_body(response).await?;

    match serde_json::from_slice(&body) {
        Ok(SplashResponse { success: true, .. }) => Ok(()),
        Ok(SplashResponse {
            success: false,
            error,
        }) => Err(SplashError::Refused(refusal_reason(
            &error.unwrap_or_default(),
            offer,
        ))),
        Err(_) => Err(SplashError::UnexpectedResponse(status.as_u16())),
    }
}

/// Reads the start of the response, which is all there is of a Splash node's.
async fn read_body(mut response: Response) -> SplashResult<Vec<u8>> {
    let mut body = Vec::new();

    while let Some(chunk) = response.chunk().await.map_err(|_| SplashError::NoAnswer)? {
        body.extend_from_slice(&chunk);

        if body.len() > MAX_RESPONSE_SIZE {
            break;
        }
    }

    Ok(body)
}

/// The node's reason for refusing the offer, made safe to show: it's kept short, doesn't repeat the
/// offer, and has no characters that are invisible or reorder the text around them.
fn refusal_reason(reason: &str, offer: &str) -> String {
    let reason: String = reason
        .replace(offer, "…")
        .chars()
        .map(|char| if char.is_control() { ' ' } else { char })
        .filter(|&char| !is_hidden(char))
        .take(MAX_REASON_LENGTH)
        .collect();

    if reason.trim().is_empty() {
        "it didn't say why".to_string()
    } else {
        reason
    }
}

#[cfg(test)]
mod tests {
    use sage_api::Asset;
    use tokio::net::TcpListener;

    use super::*;

    fn normalized(url: &str) -> SplashResult<String> {
        parse_node_url(url).map(|url| display_url(&url))
    }

    #[test]
    fn accepts_and_normalizes_node_urls() {
        for (url, expected) in [
            (DEFAULT_SPLASH_NODE_URL, DEFAULT_SPLASH_NODE_URL),
            (" http://localhost:4000/ ", "http://localhost:4000"),
            ("HTTP://LocalHost:4000", "http://localhost:4000"),
            ("http://192.168.1.20:4000", "http://192.168.1.20:4000"),
            ("http://[::1]:4000", "http://[::1]:4000"),
            (
                "https://splash.example.com/submit",
                "https://splash.example.com/submit",
            ),
        ] {
            assert_eq!(normalized(url).as_deref(), Ok(expected), "{url}");
        }
    }

    #[test]
    fn refuses_invalid_node_urls() {
        for url in [
            "",
            "localhost:4000",
            "ftp://localhost:4000",
            "file:///etc/passwd",
            "http://",
            "http://localhost:99999",
            "http://user@localhost:4000",
            "http://user:password@localhost:4000",
            "http://localhost:4000/?key=value",
            "http://localhost:4000/#fragment",
        ] {
            assert!(
                matches!(normalized(url), Err(SplashError::InvalidUrl(..))),
                "{url} must be refused"
            );
        }
    }

    #[test]
    fn recognizes_this_device() {
        let is_this_device = |url| is_this_device(&parse_node_url(url).unwrap());

        for url in [
            "http://localhost:4000",
            "http://127.0.0.1:4000",
            "http://[::1]:4000",
        ] {
            assert!(is_this_device(url), "{url}");
        }

        for url in ["http://192.168.1.20:4000", "https://localhost.example.com"] {
            assert!(!is_this_device(url), "{url}");
        }
    }

    #[test]
    fn only_active_offers_can_be_submitted() {
        for (status, expected) in [
            (OfferRecordStatus::Active, Ok(())),
            (OfferRecordStatus::Expired, Err(SplashError::OfferExpired)),
            (OfferRecordStatus::Pending, Err(SplashError::OfferNotActive)),
            (
                OfferRecordStatus::Completed,
                Err(SplashError::OfferNotActive),
            ),
            (
                OfferRecordStatus::Cancelled,
                Err(SplashError::OfferNotActive),
            ),
        ] {
            assert_eq!(check_status(status), expected);
        }
    }

    #[test]
    fn only_a_requested_token_can_be_worth_nothing() {
        let has_value = |kind, amount| {
            has_value(&OfferAsset {
                asset: Asset {
                    asset_id: None,
                    name: None,
                    ticker: None,
                    precision: 0,
                    icon_url: None,
                    description: None,
                    is_sensitive_content: false,
                    is_visible: true,
                    revocation_address: None,
                    kind,
                },
                amount: Amount::u64(amount),
                royalty: Amount::u64(0),
                nft_royalty: None,
                option_assets: None,
                nft_metadata_updater_kind: None,
            })
        };

        assert!(!has_value(AssetKind::Token, 0));
        assert!(has_value(AssetKind::Token, 1));
        assert!(has_value(AssetKind::Nft, 0));
        assert!(has_value(AssetKind::Option, 0));
    }

    #[test]
    fn refusal_reasons_are_short_and_omit_the_offer() {
        assert_eq!(
            refusal_reason("Bad\noffer offer1abc", "offer1abc"),
            "Bad offer …"
        );
        assert_eq!(refusal_reason(&"é".repeat(500), "offer1abc").len(), 400);
        assert_eq!(refusal_reason("\u{202E}Bad", "offer1abc"), "Bad");

        for blank in ["", " \n", "\u{200B}\u{202E}"] {
            assert_eq!(refusal_reason(blank, "offer1abc"), "it didn't say why");
        }
    }

    #[tokio::test]
    async fn gives_up_on_a_node_that_never_answers() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());

        // The connection is accepted by the OS and stays open for as long as the listener does.
        let result = post_offer(
            parse_node_url(&url).unwrap(),
            "offer1abc",
            Duration::from_millis(200),
        )
        .await;

        assert_eq!(result, Err(SplashError::NoAnswer));
    }
}
