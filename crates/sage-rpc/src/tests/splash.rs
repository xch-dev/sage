//! Submitting offers to a Splash node, using a stand-in for its HTTP API.

use std::{
    fs,
    sync::{Arc, Mutex},
    time::{SystemTime, UNIX_EPOCH},
};

use anyhow::Result;
use axum::{
    Router,
    body::Bytes,
    extract::State,
    http::{HeaderMap, Method, StatusCode, Uri, header::CONTENT_TYPE},
    response::{IntoResponse, Response},
};
use sage::{Error, Sage, SplashError};
use sage_api::{
    Amount, DeleteOffer, ImportOffer, Login, MakeOffer, OfferAmount, SetSplashNodeUrl,
    SubmitOfferToSplash,
};
use sage_database::OfferStatus;
use sage_wallet::WalletError;
use serde_json::{Value, json};
use tokio::net::TcpListener;

use super::{TestApp, wait_until, xch};

const DEFAULT_URL: &str = "http://localhost:4000";

/// The method, path, content type and body of a request.
pub(super) type SplashRequest = (Method, String, String, Value);

#[derive(Debug, Clone)]
pub(super) struct MockSplash {
    pub(super) url: String,
    requests: Arc<Mutex<Vec<SplashRequest>>>,
    response: Arc<Mutex<(StatusCode, HeaderMap, String)>>,
}

impl MockSplash {
    /// Starts a node that accepts every offer, as Splash's `--listen-offer-submission` does.
    pub(super) async fn start() -> Result<Self> {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let mock = Self {
            url: format!("http://{}", listener.local_addr()?),
            requests: Arc::default(),
            response: Arc::new(Mutex::new((
                StatusCode::OK,
                HeaderMap::new(),
                r#"{"success":true}"#.to_string(),
            ))),
        };
        let router = Router::new().fallback(answer).with_state(mock.clone());

        tokio::spawn(async move { axum::serve(listener, router).await });

        Ok(mock)
    }

    pub(super) fn respond(&self, status: StatusCode, body: &str) {
        *self.response.lock().unwrap() = (status, HeaderMap::new(), body.to_string());
    }

    fn redirect_to(&self, url: &str) {
        let headers = HeaderMap::from_iter([("location".parse().unwrap(), url.parse().unwrap())]);
        // This status asks for the same request, with its body, to be sent again.
        *self.response.lock().unwrap() = (StatusCode::TEMPORARY_REDIRECT, headers, String::new());
    }

    pub(super) fn requests(&self) -> Vec<SplashRequest> {
        self.requests.lock().unwrap().clone()
    }
}

async fn answer(
    State(mock): State<MockSplash>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let content_type = headers[CONTENT_TYPE].to_str().unwrap().to_string();
    let body = serde_json::from_slice(&body).unwrap();
    mock.requests
        .lock()
        .unwrap()
        .push((method, uri.to_string(), content_type, body));

    mock.response.lock().unwrap().clone().into_response()
}

fn make_offer(requested_assets: Vec<OfferAmount>) -> MakeOffer {
    MakeOffer {
        require_explicit_terms: false,
        confirmed_handles: Vec::new(),
        requested_assets,
        offered_assets: vec![xch(300)],
        fee: Amount::u64(0),
        receive_address: None,
        expires_at_second: None,
        never_expires: None,
        reserve_coins: None,
        auto_import: true,
        coin_ids: None,
        pre_split_fee: None,
        pre_split_fee_per_cost: None,
    }
}

async fn setup() -> Result<TestApp> {
    let mut app = TestApp::new().await?;
    let fingerprint = app.setup_bls_coins(&[1000; 3]).await?;
    app.login(Login { fingerprint }).await?;
    app.wait_for_coins().await;
    Ok(app)
}

pub(super) async fn submit(
    app: &TestApp,
    offer_id: &str,
    node_url: &str,
) -> std::result::Result<(), SplashError> {
    let result = app
        .sage
        .read()
        .await
        .submit_offer_to_splash(SubmitOfferToSplash {
            offer_id: offer_id.to_string(),
            node_url: node_url.to_string(),
        })
        .await;

    match result {
        Ok(_) => Ok(()),
        Err(Error::Splash(error)) => Err(error),
        Err(error) => panic!("unexpected error: {error}"),
    }
}

#[tokio::test]
async fn submits_only_the_encoded_offer() -> Result<()> {
    let app = setup().await?;
    let splash = MockSplash::start().await?;
    let offer = app.make_offer(make_offer(vec![xch(100)])).await?;
    assert!(offer.offer.starts_with("offer1"));

    submit(&app, &offer.offer_id, &splash.url).await?;
    submit(&app, &offer.offer_id, &format!("{}/submit", splash.url)).await?;

    let request = |path: &str| {
        (
            Method::POST,
            path.to_string(),
            "application/json".to_string(),
            json!({ "offer": offer.offer }),
        )
    };
    assert_eq!(splash.requests(), [request("/"), request("/submit")]);

    Ok(())
}

#[tokio::test]
async fn refuses_offers_that_should_not_be_shared() -> Result<()> {
    let app = setup().await?;
    let splash = MockSplash::start().await?;

    let zero_cat = OfferAmount {
        asset_id: Some(hex::encode([1; 32])),
        ..xch(0)
    };

    for requested in [Vec::new(), vec![zero_cat]] {
        let giveaway = app.make_offer(make_offer(requested)).await?.offer_id;
        assert_eq!(
            submit(&app, &giveaway, &splash.url).await,
            Err(SplashError::NothingRequested)
        );
    }

    let offer = app.make_offer(make_offer(vec![xch(100)])).await?.offer_id;
    let id = hex::decode(&offer)?.try_into()?;

    // The wallet would make a pending offer active again, since its coins are confirmed.
    for status in [OfferStatus::Completed, OfferStatus::Cancelled] {
        let wallet = app.sage.read().await.wallet()?;
        wallet.db.update_offer_status(id, status).await?;

        assert_eq!(
            submit(&app, &offer, &splash.url).await,
            Err(SplashError::OfferNotActive),
            "{status:?}"
        );
    }

    let wallet = app.sage.read().await.wallet()?;
    wallet
        .db
        .update_offer_status(id, OfferStatus::Expired)
        .await?;
    assert_eq!(
        submit(&app, &offer, &splash.url).await,
        Err(SplashError::OfferExpired)
    );

    app.delete_offer(DeleteOffer {
        offer_id: offer.clone(),
    })
    .await?;
    let missing = app
        .sage
        .read()
        .await
        .submit_offer_to_splash(SubmitOfferToSplash {
            offer_id: offer,
            node_url: splash.url.clone(),
        })
        .await;
    assert!(matches!(missing, Err(Error::MissingOffer(..))));

    assert!(splash.requests().is_empty());

    Ok(())
}

/// Only saved offers can be submitted, so a wallet can't make someone else's offer public. The
/// exception is a watch-only wallet, which knows the coins of the addresses it watches.
#[tokio::test]
async fn cannot_save_an_offer_made_by_someone_else() -> Result<()> {
    let mut app = setup().await?;
    let offer = app.make_offer(make_offer(vec![xch(100)])).await?.offer;

    app.setup_bls(0).await?;

    let error = app.import_offer(ImportOffer { offer }).await.unwrap_err();
    assert!(
        error
            .to_string()
            .contains(&WalletError::CannotImportOffer.to_string()),
        "{error}"
    );

    Ok(())
}

#[tokio::test]
async fn refuses_offers_of_networks_without_splash() -> Result<()> {
    let app = setup().await?;
    let splash = MockSplash::start().await?;
    let offer = app.make_offer(make_offer(vec![xch(100)])).await?;

    for network in &mut app.sage.write().await.network_list.networks {
        network.genesis_challenge = [7; 32].into();
    }

    assert_eq!(
        submit(&app, &offer.offer_id, &splash.url).await,
        Err(SplashError::UnsupportedNetwork)
    );
    assert!(splash.requests().is_empty());

    Ok(())
}

#[tokio::test]
async fn refuses_offers_past_their_expiration() -> Result<()> {
    let app = setup().await?;
    let splash = MockSplash::start().await?;
    let expires_at = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs() + 10;

    let offer = app
        .make_offer(MakeOffer {
            expires_at_second: Some(expires_at),
            ..make_offer(vec![xch(100)])
        })
        .await?;

    // Without a peer, the saved status isn't updated.
    {
        let sage = app.sage.read().await;
        let mut peers = sage.peer_state.lock().await;
        for peer in peers.peers() {
            peers.remove_peer(peer.socket_addr().ip());
        }
    }
    wait_until(expires_at).await?;

    let id = hex::decode(&offer.offer_id)?.try_into()?;
    let wallet = app.sage.read().await.wallet()?;
    let saved = wallet.db.offer(id).await?.expect("missing offer");
    assert_eq!(saved.status, OfferStatus::Active);
    assert_eq!(
        submit(&app, &offer.offer_id, &splash.url).await,
        Err(SplashError::OfferExpired)
    );
    assert!(splash.requests().is_empty());

    Ok(())
}

#[tokio::test]
async fn reports_what_the_node_answered() -> Result<()> {
    let app = setup().await?;
    let splash = MockSplash::start().await?;
    let offer = app.make_offer(make_offer(vec![xch(100)])).await?;

    // Splash refuses offers with the status 200.
    splash.respond(
        StatusCode::OK,
        r#"{"success":false,"error":"Offer exceeds maximum size of 102400 bytes"}"#,
    );
    assert_eq!(
        submit(&app, &offer.offer_id, &splash.url).await,
        Err(SplashError::Refused(
            "Offer exceeds maximum size of 102400 bytes".to_string()
        ))
    );

    for (status, body) in [
        (StatusCode::OK, "<html></html>".to_string()),
        (StatusCode::OK, "{}".to_string()),
        // It would be an answer if all of it was read, but only the start is.
        (
            StatusCode::OK,
            format!("{}{{\"success\":true}}", " ".repeat(5_000_000)),
        ),
        (StatusCode::NOT_FOUND, String::new()),
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            r#"{"success":true}"#.to_string(),
        ),
        (
            StatusCode::TOO_MANY_REQUESTS,
            r#"{"success":false,"error":"Too many requests"}"#.to_string(),
        ),
    ] {
        splash.respond(status, &body);
        assert_eq!(
            submit(&app, &offer.offer_id, &splash.url).await,
            Err(SplashError::UnexpectedResponse(status.as_u16()))
        );
    }

    // A failure doesn't stop the offer from being submitted again.
    splash.respond(StatusCode::OK, r#"{"success":true}"#);
    submit(&app, &offer.offer_id, &splash.url).await?;

    Ok(())
}

#[tokio::test]
async fn never_sends_the_offer_to_a_redirect() -> Result<()> {
    let app = setup().await?;
    let splash = MockSplash::start().await?;
    let other = MockSplash::start().await?;
    let offer = app.make_offer(make_offer(vec![xch(100)])).await?;

    splash.redirect_to(&other.url);

    assert_eq!(
        submit(&app, &offer.offer_id, &splash.url).await,
        Err(SplashError::Redirected)
    );
    assert_eq!(splash.requests().len(), 1);
    assert!(other.requests().is_empty());

    Ok(())
}

#[tokio::test]
async fn tells_an_unreachable_node_from_one_that_does_not_answer() -> Result<()> {
    let app = setup().await?;
    let offer = app.make_offer(make_offer(vec![xch(100)])).await?;

    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let url = format!("http://{}", listener.local_addr()?);

    // It hangs up once it's connected to, so it may have received the offer.
    let server = tokio::spawn(async move {
        drop(listener.accept().await);
        drop(listener);
    });
    assert_eq!(
        submit(&app, &offer.offer_id, &url).await,
        Err(SplashError::NoAnswer)
    );
    server.await?;

    assert_eq!(
        submit(&app, &offer.offer_id, &url).await,
        Err(SplashError::Unreachable(url))
    );

    Ok(())
}

#[tokio::test]
async fn saves_a_valid_node_url() -> Result<()> {
    let app = TestApp::new().await?;
    let mut sage = app.sage.write().await;
    let set = |sage: &mut Sage, url: Option<&str>| {
        sage.set_splash_node_url(SetSplashNodeUrl {
            url: url.map(str::to_string),
        })
        .map(|response| response.url)
    };
    let is_saved = |url: &str| -> Result<bool> {
        let config = fs::read_to_string(app._dir.path().join("config.toml"))?;
        Ok(config.contains(&format!("splash_node_url = \"{url}\"")))
    };

    assert_eq!(sage.config.network.splash_node_url, DEFAULT_URL);

    let url = "http://192.168.1.20:4000";
    assert_eq!(set(&mut sage, Some("http://192.168.1.20:4000/"))?, url);
    assert_eq!(sage.config.network.splash_node_url, url);
    assert!(is_saved(url)?);

    let invalid = set(&mut sage, Some("192.168.1.20:4000"));
    assert!(matches!(
        invalid,
        Err(Error::Splash(SplashError::InvalidUrl(..)))
    ));
    assert!(is_saved(url)?);

    assert_eq!(set(&mut sage, None)?, DEFAULT_URL);
    assert!(is_saved(DEFAULT_URL)?);

    // A URL that couldn't be saved isn't used, and can be saved again.
    let path = app._dir.path().join("config.toml");
    fs::remove_file(&path)?;
    fs::create_dir(&path)?;
    assert!(set(&mut sage, Some(url)).is_err());
    assert_eq!(sage.config.network.splash_node_url, DEFAULT_URL);
    assert!(set(&mut sage, Some(url)).is_err());

    fs::remove_dir(&path)?;
    assert_eq!(set(&mut sage, Some(url))?, url);
    assert!(is_saved(url)?);

    Ok(())
}
