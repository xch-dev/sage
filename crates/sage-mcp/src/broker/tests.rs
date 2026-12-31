use std::sync::atomic::{AtomicU64, AtomicUsize};

use sage::Sage;
use sage_api::{GetDerivations, HandleRecord, HandleStatus, HandleVerification, Logout};
use sage_auth::{AccessLevel, WalletScope};
use sage_wallet_methods::{
    WalletApprovalResponse, WalletSendXch, WalletSendXchApprovalResponse, WalletSendXchHandle,
};
use serde_json::json;
use tempfile::TempDir;
use tokio::{sync::RwLock, time::timeout};

use super::*;
use crate::{
    Agent, AgentAccess, AgentEdit, AgentServerSettings, UpdatedAgent, agent, custom,
    find_agent_tool, login, open_store, two_wallets,
};

const ADDRESS: &str = "txch19hutewzq3z4l6y3fsw5laatre79tuz5p43jlvag0yz466xx9l7vs4vnpem";

const GRANT: [Capability; 3] = [
    Capability::WalletSendXch,
    Capability::WalletSignMessage,
    Capability::WalletCreateOffer,
];

#[derive(Default)]
struct CountingHost {
    arrived: AtomicUsize,
}

impl ApprovalHost for CountingHost {
    fn approvals_changed(&self, arrived: bool) {
        self.arrived
            .fetch_add(usize::from(arrived), Ordering::SeqCst);
    }
}

struct Fixture {
    broker: AgentBroker,
    host: Arc<CountingHost>,
    /// Added to the broker's clock, but not to the gate's.
    skipped_ms: Arc<AtomicU64>,
    sage: Arc<RwLock<Sage>>,
    me: AgentRef,
    a: u32,
    b: u32,
    _dir: TempDir,
}

fn find(tool: &str) -> &'static AgentTool {
    find_agent_tool(tool).unwrap()
}

fn soon() -> Instant {
    Instant::now()
}

fn later() -> Instant {
    Instant::now() + Duration::from_secs(20)
}

fn send(amount: &str) -> Value {
    json!({ "address": ADDRESS, "amount": amount, "fee": "9000" })
}

fn approve() -> Decision {
    Decision::Approve {
        response: None,
        handle_change_acknowledged: false,
    }
}

fn approve_fee(fee: &str) -> Decision {
    Decision::Approve {
        response: Some(WalletApprovalResponse::SendXch(
            WalletSendXchApprovalResponse {
                selected_fee: fee.to_string(),
                confirmed_address: None,
            },
        )),
        handle_change_acknowledged: false,
    }
}

impl Fixture {
    /// Wallet `a` is open, and the agent may use every wallet.
    async fn new() -> Self {
        let (sage, a, b, dir) = two_wallets().await;
        login(&sage, a).await;
        let store = open_store(dir.path()).await;
        let agent = agent(&GRANT, WalletScope::AllWallets);
        store.insert_agent(&agent, "hash").await.unwrap();
        let host = Arc::new(CountingHost::default());
        let skipped_ms = Arc::new(AtomicU64::new(0));
        let skipped = skipped_ms.clone();
        let clock: Clock =
            Arc::new(move || unix_timestamp_ms() as u64 + skipped.load(Ordering::SeqCst));
        let gate = Gate::new(sage.clone());
        Self {
            broker: AgentBroker::with_clock(gate, store, host.clone(), clock),
            host,
            skipped_ms,
            sage,
            me: AgentRef {
                id: agent.id,
                token_hash: "hash".to_string(),
            },
            a,
            b,
            _dir: dir,
        }
    }

    fn skip(&self, ms: u64) {
        self.skipped_ms.fetch_add(ms, Ordering::SeqCst);
    }

    async fn message(&self, message: &str) -> Value {
        let derivations = GetDerivations {
            hardened: false,
            offset: 0,
            limit: 1,
        };
        let sage = self.sage.read().await;
        let key = sage.get_derivations(derivations).await.unwrap();
        json!({ "message": message, "publicKey": key.derivations[0].public_key })
    }

    async fn call(
        &self,
        tool: &str,
        arguments: &Value,
        deadline: Instant,
    ) -> Result<CallOutcome, ToolError> {
        self.broker
            .call(&self.me, find(tool), arguments.clone(), deadline)
            .await
    }

    async fn collect(&self, id: &str) -> Result<CallOutcome, ToolError> {
        self.broker.collect(&self.me, id, later()).await
    }

    async fn waiting(&self) -> Vec<String> {
        let pending = self.broker.pending().await.unwrap();
        pending.into_iter().map(|pending| pending.id).collect()
    }

    /// Makes a call that waits for the user, and gives up on it at once.
    async fn ask(&self, tool: &str, arguments: &Value) -> String {
        let outcome = self.call(tool, arguments, soon()).await.unwrap();
        let CallOutcome::Waiting { request_id, .. } = outcome else {
            panic!("the call didn't wait: {outcome:?}");
        };
        self.shown(request_id).await
    }

    /// Waits until the user is shown the request, and returns its ID.
    async fn shown(&self, request_id: String) -> String {
        timeout(Duration::from_secs(10), async {
            while !self.waiting().await.contains(&request_id) {
                sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("the request reaches the user");
        request_id
    }

    /// Has the user approve a signature, and returns the request's ID.
    async fn sign(&self, arguments: &Value) -> String {
        let id = self.ask("sign_message", arguments).await;
        self.broker.resolve(&id, approve()).unwrap();
        assert!(matches!(self.collect(&id).await, Ok(CallOutcome::Done(_))));
        id
    }

    async fn code(&self, id: &str) -> &'static str {
        self.collect(id).await.unwrap_err().code
    }

    fn store(&self) -> &AgentStore {
        self.broker.store()
    }

    async fn set_server(&self, enabled: bool) {
        let settings = AgentServerSettings {
            enabled,
            ..Default::default()
        };
        self.store().set_server_settings(settings).await.unwrap();
    }

    async fn set_agent(&self, capabilities: &[Capability], scope: WalletScope) {
        let now = self.agent().await;
        let edit = AgentEdit {
            access: custom(capabilities, now.can_request_permissions),
            wallet_scope: scope,
            ..now.edit()
        };
        self.edit(&edit).await;
    }

    async fn edit(&self, edit: &AgentEdit) {
        let now = self.agent().await.updated_at_ms;
        let updated = self.store().update_agent(&self.me.id, edit, now).await;
        assert!(matches!(updated, Ok(UpdatedAgent::Saved(_))));
    }

    async fn agent(&self) -> Agent {
        let agent = self.store().get_agent(&self.me.id).await;
        agent.unwrap().unwrap()
    }

    fn arrived(&self) -> usize {
        self.host.arrived.load(Ordering::SeqCst)
    }
}

fn with_repeat(arguments: &Value, id: &str) -> Value {
    let mut arguments = arguments.clone();
    arguments["repeatOf"] = json!(id);
    arguments
}

#[tokio::test]
async fn an_approved_call_returns_its_result_to_the_agent_that_waited() {
    let f = Fixture::new().await;
    let message = f.message("hi").await;
    let decide = async {
        while f.waiting().await.is_empty() {
            sleep(Duration::from_millis(5)).await;
        }
        let id = f.waiting().await.remove(0);
        f.broker.resolve(&id, approve()).unwrap();
        id
    };
    let (outcome, id) = tokio::join!(f.call("sign_message", &message, later()), decide);
    let Ok(CallOutcome::Done(Value::String(signature))) = outcome else {
        panic!("{outcome:?}");
    };
    assert_eq!(signature.trim_start_matches("0x").len(), 192);
    assert_eq!(
        f.broker.resolve(&id, approve()),
        Err(ResolveError::NotWaiting)
    );
}

#[tokio::test]
async fn a_disconnected_agent_can_collect_its_result() {
    let f = Fixture::new().await;
    // `ask` gives up before the user decides.
    let id = f.ask("sign_message", &f.message("hi").await).await;
    f.broker.resolve(&id, approve()).unwrap();
    // Gives up while the call runs.
    let _ = f.broker.collect(&f.me, &id, soon()).await;
    let first = f.collect(&id).await.unwrap();
    assert!(matches!(first, CallOutcome::Done(_)));
    assert_eq!(f.collect(&id).await.unwrap(), first);
}

#[tokio::test]
async fn the_same_call_joins_the_one_that_waits() {
    let f = Fixture::new().await;
    let other_fee = json!({ "address": ADDRESS, "amount": "1", "fee": "5" });
    let (first, second) = (send("1"), send("1"));
    let (first, second, third) = tokio::join!(
        f.call("send_xch", &first, soon()),
        f.call("send_xch", &second, soon()),
        f.call("send_xch", &other_fee, soon()),
    );
    let id = |outcome: Result<CallOutcome, ToolError>| match outcome {
        Ok(CallOutcome::Waiting { request_id, .. }) => request_id,
        other => panic!("{other:?}"),
    };
    let first = id(first);
    assert_eq!(first, id(second));
    assert_eq!(first, id(third));
    assert_ne!(first, f.ask("send_xch", &send("2")).await);
    // The first dialog can still be preparing when the second is shown.
    f.shown(first).await;
    assert_eq!(f.waiting().await.len(), 2);
    assert_eq!(f.arrived(), 2);
}

#[tokio::test]
async fn an_offer_with_another_expiry_is_another_request() {
    let f = Fixture::new().await;
    let offer = |expires: u64| {
        json!({
            "offerAssets": [{ "amount": 1000 }],
            "requestAssets": [],
            "expiresAtSecond": expires,
        })
    };
    let first = f.ask("create_offer", &offer(4_000_000_000)).await;
    assert_eq!(first, f.ask("create_offer", &offer(4_000_000_000)).await);
    assert_ne!(first, f.ask("create_offer", &offer(4_000_000_001)).await);
}

#[tokio::test]
async fn a_repeat_returns_the_earlier_result_without_asking() {
    let f = Fixture::new().await;
    let message = f.message("hi").await;
    let id = f.sign(&message).await;
    let Ok(CallOutcome::Done(signature)) = f.collect(&id).await else {
        panic!("no result");
    };
    let expected = CallOutcome::Repeated {
        request_id: id.clone(),
        value: signature,
    };
    assert_eq!(
        f.call("sign_message", &message, later()).await,
        Ok(expected)
    );
    assert_eq!(f.arrived(), 1);

    f.skip(RESULT_LIFETIME_MS);
    assert_ne!(f.ask("sign_message", &message).await, id);
    assert_eq!(f.code(&id).await, "unknown_request");
}

#[tokio::test]
async fn a_send_the_wallet_cannot_cover_was_not_sent() {
    let f = Fixture::new().await;
    let id = f.ask("send_xch", &send("1")).await;
    f.broker.resolve(&id, approve_fee("3")).unwrap();
    let error = f.collect(&id).await.unwrap_err();
    assert_eq!(error.code, "insufficient_funds", "{error:?}");
    assert!(!error.message.contains("get_transactions"), "{error:?}");

    // The user isn't told that it may have been, either.
    f.ask("send_xch", &with_repeat(&send("1"), &id)).await;
    let earlier = f.broker.pending().await.unwrap().remove(0).earlier.unwrap();
    assert!(earlier.error.is_some() && !earlier.may_have_been_sent);
}

#[tokio::test]
async fn an_offer_the_wallet_cannot_cover_was_not_sent() {
    let f = Fixture::new().await;
    let whole = json!({ "offerAssets": [{ "amount": 1000 }], "requestAssets": [] });
    let mut split = whole.clone();
    split["preSplitFee"] = json!("1");
    for offer in [whole, split] {
        let id = f.ask("create_offer", &offer).await;
        f.broker.resolve(&id, approve()).unwrap();
        let error = f.collect(&id).await.unwrap_err();
        assert_eq!(error.code, "insufficient_funds", "{error:?}");
        assert!(!error.message.contains("get_transactions"), "{error:?}");
    }
}

#[tokio::test]
async fn a_partial_offer_that_expired_while_the_user_decided_was_not_sent() {
    let f = Fixture::new().await;
    let expires = unix_timestamp_ms() as u64 / 1000 + 5;
    let offer = json!({
        "offerAsset": { "assetId": "cd".repeat(32), "amount": 1 },
        "requestAsset": { "amount": 1 },
        "expiresAtSecond": expires,
    });
    let id = f.ask("create_partial_offer", &offer).await;
    while unix_timestamp_ms() as u64 / 1000 < expires {
        sleep(Duration::from_millis(100)).await;
    }
    f.broker.resolve(&id, approve()).unwrap();
    let error = f.collect(&id).await.unwrap_err();
    assert_eq!(error.code, "invalid_request", "{error:?}");
    assert!(error.message.contains("in the past"), "{error:?}");
    assert!(!error.message.contains("get_transactions"), "{error:?}");
}

#[tokio::test]
async fn a_partial_offer_of_a_token_the_wallet_lacks_was_not_sent() {
    let f = Fixture::new().await;
    let offer = json!({
        "offerAsset": { "assetId": "cd".repeat(32), "amount": 1 },
        "requestAsset": { "amount": 1 },
    });
    let id = f.ask("create_partial_offer", &offer).await;
    f.broker.resolve(&id, approve()).unwrap();
    let error = f.collect(&id).await.unwrap_err();
    assert_eq!(error.code, "invalid_request", "{error:?}");
    assert!(error.message.contains("Missing asset"), "{error:?}");
    assert!(!error.message.contains("get_transactions"), "{error:?}");
}

#[tokio::test]
async fn a_failed_send_counts_as_sent() {
    let f = Fixture::new().await;
    let id = f.ask("send_xch", &send("1")).await;
    // The amount and the fee together are more than there can be.
    let fee = u64::MAX.to_string();
    f.broker.resolve(&id, approve_fee(&fee)).unwrap();
    let error = f.collect(&id).await.unwrap_err();
    assert_eq!(error.code, "internal_error", "{error:?}");
    assert!(error.message.starts_with("send_xch failed: "), "{error:?}");
    assert!(error.message.contains("get_transactions"), "{error:?}");

    let repeated = f.call("send_xch", &send("1"), later()).await.unwrap_err();
    assert!(repeated.message.starts_with(&error.message));
    assert!(repeated.message.contains(&format!("repeatOf: \"{id}\"")));
    assert_eq!(f.arrived(), 1);

    // The user is told the error, without the advice for the agent.
    f.ask("send_xch", &with_repeat(&send("1"), &id)).await;
    let pending = f.broker.pending().await.unwrap().remove(0);
    let earlier = pending.earlier.unwrap();
    assert!(earlier.may_have_been_sent);
    let error = earlier.error.unwrap();
    assert!(!error.contains("get_transactions"), "{error}");
}

#[tokio::test]
async fn repeat_of_asks_once_more() {
    let f = Fixture::new().await;
    let message = f.message("hi").await;
    let first = f.sign(&message).await;
    let again = with_repeat(&message, &first);

    let second = f.ask("sign_message", &again).await;
    assert_ne!(first, second);
    let pending = f.broker.pending().await.unwrap().remove(0);
    assert_eq!(pending.earlier.unwrap().error, None);
    assert!(pending.similar_approved_at_ms.is_some());
    assert_eq!(second, f.ask("sign_message", &again).await);

    // One that was rejected can be asked for again.
    f.broker.resolve(&second, Decision::Reject).unwrap();
    let third = f.ask("sign_message", &again).await;
    assert_ne!(second, third);
    f.broker.resolve(&third, approve()).unwrap();
    f.collect(&third).await.unwrap();
    // Sent again after it ran, it's the same request.
    let outcome = f.call("sign_message", &again, later()).await.unwrap();
    assert!(matches!(outcome, CallOutcome::Repeated { request_id, .. } if request_id == third));
    // The next one has to name the latest.
    let next = f.ask("sign_message", &with_repeat(&message, &third)).await;
    assert!(![first, second, third].contains(&next));
}

#[tokio::test]
async fn repeat_of_must_name_the_latest_identical_request_that_ran() {
    let f = Fixture::new().await;
    let message = f.message("hi").await;
    let refused = async |arguments: Value| {
        let error = f
            .call("sign_message", &arguments, soon())
            .await
            .unwrap_err();
        assert_eq!(error.code, "invalid_request", "{error:?}");
    };
    refused(with_repeat(&message, "unknown")).await;
    let mut number = message.clone();
    number["repeatOf"] = json!(1);
    refused(number).await;

    let waiting = f.ask("sign_message", &message).await;
    refused(with_repeat(&message, &waiting)).await;
    f.broker.resolve(&waiting, approve()).unwrap();
    f.collect(&waiting).await.unwrap();
    refused(with_repeat(&f.message("other").await, &waiting)).await;

    let other = Agent {
        id: "agent-2".to_string(),
        ..agent(&GRANT, WalletScope::AllWallets)
    };
    f.store().insert_agent(&other, "other").await.unwrap();
    let other = AgentRef {
        id: other.id,
        token_hash: "other".to_string(),
    };
    let repeat = with_repeat(&message, &waiting);
    let theirs = f
        .broker
        .call(&other, find("sign_message"), repeat, soon())
        .await;
    assert_eq!(theirs.unwrap_err().code, "invalid_request");
    let theirs = f.broker.collect(&other, &waiting, soon()).await;
    assert_eq!(theirs.unwrap_err().code, "unknown_request");
}

#[tokio::test]
async fn a_rejected_call_can_be_asked_again() {
    let f = Fixture::new().await;
    let id = f.ask("send_xch", &send("1")).await;
    f.broker.resolve(&id, Decision::Reject).unwrap();
    assert_eq!(f.code(&id).await, "user_denied");
    assert_ne!(f.ask("send_xch", &send("1")).await, id);
}

#[tokio::test]
async fn an_expired_request_cannot_be_approved() {
    let f = Fixture::new().await;
    let id = f.ask("send_xch", &send("1")).await;
    f.skip(APPROVAL_TIMEOUT_MS);
    let late = f.broker.resolve(&id, approve_fee("0"));
    assert_eq!(late, Err(ResolveError::NotWaiting));
    assert_eq!(f.code(&id).await, "approval_expired");
}

#[tokio::test]
async fn requests_expire_on_their_own() {
    let f = Fixture::new().await;
    let id = f.ask("send_xch", &send("1")).await;
    f.skip(APPROVAL_TIMEOUT_MS);
    assert_eq!(f.code(&id).await, "approval_expired");
}

#[tokio::test]
async fn three_requests_can_wait_for_each_agent() {
    let f = Fixture::new().await;
    for amount in ["1", "2", "3"] {
        f.ask("send_xch", &send(amount)).await;
    }
    let fourth = f.call("send_xch", &send("4"), soon()).await;
    assert_eq!(fourth.unwrap_err().code, "too_many_pending_approvals");
    // Joining one needs no place.
    f.ask("send_xch", &send("3")).await;

    let other = Agent {
        id: "agent-2".to_string(),
        ..agent(&GRANT, WalletScope::AllWallets)
    };
    f.store().insert_agent(&other, "other").await.unwrap();
    let other = AgentRef {
        id: other.id,
        token_hash: "other".to_string(),
    };
    let theirs = f
        .broker
        .call(&other, find("send_xch"), send("1"), soon())
        .await;
    assert!(matches!(theirs, Ok(CallOutcome::Waiting { .. })));
}

#[tokio::test]
async fn closing_ends_waiting_requests() {
    for reason in [
        CloseReason::TokenRotated,
        CloseReason::Revoked,
        CloseReason::ServerOff,
    ] {
        let f = Fixture::new().await;
        let id = f.ask("send_xch", &send("1")).await;
        f.broker.close_agent("someone else", reason);
        assert_eq!(f.waiting().await, [id.as_str()]);
        f.broker.close_agent(&f.me.id, reason);
        assert!(f.waiting().await.is_empty());
        assert_eq!(f.collect(&id).await, Err(reason.error()));
    }
}

#[tokio::test]
async fn an_approved_call_that_has_not_started_can_be_cancelled() {
    let f = Fixture::new().await;
    let id = f.ask("sign_message", &f.message("hi").await).await;
    // Holds the call up before the gate has checked it.
    let wallet = f.sage.write().await;
    f.broker.resolve(&id, approve()).unwrap();
    sleep(Duration::from_millis(50)).await;
    // Off and straight back on again.
    f.set_server(false).await;
    f.broker.close_all(CloseReason::ServerOff);
    f.set_server(true).await;
    drop(wallet);

    assert_eq!(f.collect(&id).await, Err(CloseReason::ServerOff.error()));
    // It never ran, so asking again opens a new dialog.
    assert_ne!(f.ask("sign_message", &f.message("hi").await).await, id);
}

#[tokio::test]
async fn revoking_or_rotating_stops_an_approved_call_that_has_not_started() {
    for reason in [CloseReason::Revoked, CloseReason::TokenRotated] {
        let f = Fixture::new().await;
        let id = f.ask("sign_message", &f.message("hi").await).await;
        let wallet = f.sage.write().await;
        f.broker.resolve(&id, approve()).unwrap();
        sleep(Duration::from_millis(50)).await;
        f.broker.close_agent(&f.me.id, reason);
        drop(wallet);
        assert_eq!(f.collect(&id).await, Err(reason.error()));
    }
}

#[tokio::test]
async fn a_lost_send_may_have_been_sent() {
    let f = Fixture::new().await;
    let partial = json!({
        "offerAsset": { "amount": 1 },
        "requestAsset": { "assetId": "ab".repeat(32), "amount": 1 },
    });
    for (tool, arguments, warns) in [
        ("send_xch", send("1"), true),
        ("create_partial_offer", partial, true),
        ("sign_message", f.message("hi").await, false),
    ] {
        let id = f.ask(tool, &arguments).await;
        f.broker
            .supervise(id.clone(), true, async { panic!("lost") });
        let error = f.collect(&id).await.unwrap_err();
        assert!(error.message.contains("lost the result"), "{error:?}");
        assert_eq!(error.message.contains("get_transactions"), warns);
    }
}

#[tokio::test]
async fn completed_calls_are_retrievable_after_their_deadline() {
    let f = Fixture::new().await;
    let mut send_args = send("1");
    send_args["clawback"] = json!(1_700_000_000);
    let offer_args = json!({
        "offerAssets": [{ "amount": 1 }],
        "requestAssets": [],
        "expiresAtSecond": 1_700_000_000,
    });
    let partial_args = json!({
        "offerAsset": { "amount": 1 },
        "requestAsset": { "assetId": "ab".repeat(32), "amount": 1 },
        "expiresAtSecond": 1_700_000_000,
    });
    for (name, args) in [
        ("send_xch", send_args),
        ("create_offer", offer_args),
        ("create_partial_offer", partial_args),
    ] {
        let tool = find(name);
        let source = f.broker.source(&f.me.token_hash);
        let json = args.to_string();
        let call = prepare_wallet_call(
            &f.broker.0.gate,
            &source,
            tool.call_method().unwrap(),
            MethodParams::new(Some(&json)),
        )
        .await
        .unwrap();
        let (wallet, network) = f.broker.open_wallet().await.unwrap();
        let identity = Identity {
            tool: tool.name,
            fingerprint: wallet.unwrap(),
            network,
            call: comparable(name, &call).unwrap(),
        };
        // Seed a completed call without making this test wait for a real deadline.
        let now = f.broker.now();
        let id = f
            .broker
            .requests()
            .place(&f.me.id, identity, tool.capability(), None, now)
            .unwrap()
            .id;
        f.broker
            .requests()
            .finish(&id, Ok(json!("saved")), true, now);
        assert_eq!(
            f.call(name, &args, later()).await,
            Ok(CallOutcome::Repeated {
                request_id: id.clone(),
                value: json!("saved"),
            })
        );
        let fresh = f.call(name, &with_repeat(&args, &id), later()).await;
        assert_eq!(fresh.unwrap_err().code, "invalid_request");
    }
    assert_eq!(f.arrived(), 0);
}

#[tokio::test]
async fn padded_addresses_are_accepted_like_other_wallet_recipients() {
    let f = Fixture::new().await;
    let mut args = send("1");
    args["address"] = json!(format!(" {ADDRESS}\n"));
    let id = f.ask("send_xch", &args).await;
    assert_eq!(f.ask("send_xch", &send("1")).await, id);
}

#[tokio::test]
async fn a_clawback_that_has_passed_is_refused_without_asking() {
    let f = Fixture::new().await;
    for clawback in [0, 1_700_000_000] {
        let mut arguments = send("1");
        arguments["clawback"] = json!(clawback);
        let refused = f.call("send_xch", &arguments, later()).await;
        assert_eq!(refused.unwrap_err().code, "invalid_request");
    }
    assert_eq!(f.arrived(), 0);
}

#[tokio::test]
async fn a_repeat_is_still_marked_once_the_earlier_request_is_forgotten() {
    let f = Fixture::new().await;
    let message = f.message("hi").await;
    let first = f.sign(&message).await;
    f.skip(RESULT_LIFETIME_MS - 60_000);
    f.ask("sign_message", &with_repeat(&message, &first)).await;
    f.skip(120_000);
    assert_eq!(f.code(&first).await, "unknown_request");
    let pending = f.broker.pending().await.unwrap().remove(0);
    assert!(pending.earlier.is_some());
    assert!(pending.similar_approved_at_ms.is_some());
}

#[tokio::test]
async fn a_repeat_that_expired_can_be_asked_for_again() {
    let f = Fixture::new().await;
    let message = f.message("hi").await;
    let first = f.sign(&message).await;
    let again = with_repeat(&message, &first);
    let second = f.ask("sign_message", &again).await;
    f.skip(APPROVAL_TIMEOUT_MS);
    assert_eq!(f.code(&second).await, "approval_expired");
    assert_ne!(f.ask("sign_message", &again).await, second);
}

#[tokio::test]
async fn results_go_only_to_an_agent_that_may_still_have_them() {
    let f = Fixture::new().await;
    let id = f.sign(&f.message("hi").await).await;

    // Another open wallet makes no difference.
    login(&f.sage, f.b).await;
    assert!(f.collect(&id).await.is_ok());

    let only_b = WalletScope::SelectedWallets {
        fingerprints: vec![f.b],
    };
    f.set_agent(&GRANT, only_b).await;
    let error = f.collect(&id).await.unwrap_err();
    assert_eq!(error.code, "wallet_not_in_scope");
    assert!(error.message.contains("The request ran"), "{error:?}");
    f.set_agent(&[Capability::WalletSendXch], WalletScope::AllWallets)
        .await;
    assert_eq!(f.code(&id).await, "permission_denied");
    f.set_agent(&GRANT, WalletScope::AllWallets).await;

    f.store()
        .set_agent_token_hash(&f.me.id, "new")
        .await
        .unwrap();
    f.broker.close_agent(&f.me.id, CloseReason::TokenRotated);
    assert_eq!(f.code(&id).await, "unauthorized");
    let new = AgentRef {
        token_hash: "new".to_string(),
        ..f.me.clone()
    };
    assert!(f.broker.collect(&new, &id, soon()).await.is_ok());

    f.broker.close_agent(&f.me.id, CloseReason::Revoked);
    let revoked = f.broker.collect(&new, &id, soon()).await;
    assert_eq!(revoked, Err(CloseReason::Revoked.error()));
}

#[tokio::test]
async fn a_withheld_send_may_have_been_sent() {
    let f = Fixture::new().await;
    let id = f.ask("send_xch", &send("1")).await;
    f.broker.resolve(&id, approve_fee("0")).unwrap();
    f.collect(&id).await.unwrap_err();
    f.set_agent(&[], WalletScope::AllWallets).await;
    let error = f.collect(&id).await.unwrap_err();
    assert_eq!(error.code, "permission_denied");
    assert!(error.message.contains(MAY_HAVE_BEEN_SENT));
}

/// Calls whose approval ends with the wallet session.
fn bound_to_session() -> [(&'static str, Value); 2] {
    let mut handle = send("1");
    handle["address"] = json!("@alice");
    let offer = json!({
        "offerAsset": { "assetId": "cd".repeat(32), "amount": 10 },
        "requestAsset": { "amount": 1000 },
    });
    [("send_xch", handle), ("create_partial_offer", offer)]
}

#[tokio::test]
async fn reopening_the_wallet_closes_session_approvals_without_a_retry() {
    let f = Fixture::new().await;
    for (tool, args) in bound_to_session() {
        let id = f.ask(tool, &args).await;
        f.sage.write().await.switch_wallet().await.unwrap();
        assert!(f.waiting().await.is_empty(), "{tool}");
        assert_eq!(f.code(&id).await, "wallet_changed", "{tool}");
    }
}

#[tokio::test]
async fn reopening_the_wallet_does_not_join_a_stale_session_approval() {
    let f = Fixture::new().await;
    for (tool, args) in bound_to_session() {
        let first = f.ask(tool, &args).await;
        assert_eq!(f.ask(tool, &args).await, first, "{tool}");
        f.sage.write().await.switch_wallet().await.unwrap();
        let second = f.ask(tool, &args).await;
        assert_ne!(first, second, "{tool}");
        assert_eq!(f.code(&first).await, "wallet_changed", "{tool}");
        assert_eq!(f.waiting().await, std::slice::from_ref(&second), "{tool}");

        // The new offer belongs to the open session, so approving it isn't refused for that.
        let (decision, code) = match tool {
            "send_xch" => (Decision::Reject, "user_denied"),
            // The wallet doesn't have the token.
            _ => (approve(), "invalid_request"),
        };
        f.broker.resolve(&second, decision).unwrap();
        assert_eq!(f.code(&second).await, code, "{tool}");
    }
}

#[tokio::test]
async fn switching_wallet_or_logging_out_closes_the_dialog() {
    let f = Fixture::new().await;
    let id = f.ask("send_xch", &send("1")).await;
    login(&f.sage, f.b).await;
    // Without anyone looking at the list.
    assert_eq!(f.code(&id).await, "wallet_changed");

    login(&f.sage, f.a).await;
    let id = f.ask("send_xch", &send("1")).await;
    f.sage.write().await.logout(Logout {}).await.unwrap();
    assert!(f.waiting().await.is_empty());
    assert_eq!(f.code(&id).await, "wallet_changed");
    let logged_out = f.call("send_xch", &send("1"), soon()).await;
    assert_eq!(logged_out.unwrap_err().code, "no_wallet");
}

#[tokio::test]
async fn a_wallet_switched_while_the_dialog_is_built_files_nothing() {
    let f = Fixture::new().await;
    let id = "id".to_string();
    let identity = Identity {
        tool: "send_xch",
        fingerprint: f.a,
        network: "testnet11".to_string(),
        call: json!({}),
    };
    let capability = Capability::WalletSendXch;
    {
        let mut requests = f.broker.requests();
        let now = f.broker.now();
        requests
            .place(&f.me.id, identity, Some(capability), None, now)
            .unwrap();
        requests.records[0].id = id.clone();
    }
    login(&f.sage, f.b).await;
    let source = f.broker.source("hash");
    let arguments = send("1").to_string();
    let params = MethodParams::new(Some(&arguments));
    let call = prepare_wallet_call(f.broker.gate(), &source, &WalletSendXch, params).await;
    let Ok(call) = call else {
        panic!("the call is allowed");
    };
    f.broker
        .prepare(id.clone(), "hash".to_string(), find("send_xch"), call)
        .await;
    assert!(f.waiting().await.is_empty());
    assert_eq!(f.code(&id).await, "wallet_changed");
    assert_eq!(f.arrived(), 0);
}

#[tokio::test]
async fn the_grant_is_checked_before_anything_else() {
    let f = Fixture::new().await;
    f.set_agent(&[], WalletScope::AllWallets).await;
    let error = f.call("send_xch", &json!({ "nonsense": 1 }), soon()).await;
    assert_eq!(error.unwrap_err().code, "permission_denied");
    f.set_agent(&GRANT, WalletScope::AllWallets).await;
    let mut hidden = send("1");
    hidden["auto_submit"] = json!(true);
    for bad in [json!({ "nonsense": 1 }), hidden] {
        let error = f.call("send_xch", &bad, soon()).await;
        assert_eq!(error.unwrap_err().code, "invalid_request");
    }

    // Also when it's taken away while the user decides.
    let id = f.ask("send_xch", &send("1")).await;
    f.set_agent(&[], WalletScope::AllWallets).await;
    f.broker.resolve(&id, approve_fee("0")).unwrap();
    assert_eq!(f.code(&id).await, "permission_denied");
}

#[tokio::test]
async fn a_bad_approval_leaves_the_request_waiting() {
    let f = Fixture::new().await;
    let id = f.ask("send_xch", &send("1")).await;
    for decision in [approve(), approve_fee("1.5"), approve_fee("")] {
        let invalid = f.broker.resolve(&id, decision);
        assert!(matches!(invalid, Err(ResolveError::Invalid(_))));
    }
    assert_eq!(f.waiting().await, [id]);
}

#[tokio::test]
async fn a_changed_handle_has_to_be_acknowledged() {
    let f = Fixture::new().await;
    let id = f.ask("send_xch", &send("1")).await;
    let show = |record: Option<HandleRecord>| {
        let mut requests = f.broker.requests();
        let mut taken = {
            let approval_id = requests.approval_id(&id).unwrap();
            requests.queue.take(&approval_id).unwrap()
        };
        let Work::Call { body, .. } = &mut taken.data.work else {
            panic!("not a call");
        };
        let WalletApprovalBody::SendXch { handle, .. } = body else {
            panic!("not a send");
        };
        *handle = Some(Box::new(WalletSendXchHandle {
            record,
            error: None,
        }));
        let request = Pendable::Operation(taken.request().unwrap().clone());
        let now = f.broker.now();
        requests
            .queue
            .insert(request, taken.data, now, APPROVAL_TIMEOUT_MS)
            .unwrap();
    };
    let with_tick = |handle_change_acknowledged| match approve_fee("0") {
        Decision::Approve { response, .. } => Decision::Approve {
            response,
            handle_change_acknowledged,
        },
        Decision::Reject => unreachable!(),
    };
    let record = |changed_from: Option<&str>| HandleRecord {
        handle: "alice".to_string(),
        handle_hash: String::new(),
        address: ADDRESS.to_string(),
        status: HandleStatus::Verified,
        previous_address: None,
        last_sent_address: None,
        changed_from: changed_from.map(ToString::to_string),
        cached: false,
        verification: HandleVerification::Verified,
        verification_reason: None,
        owner_launcher_id: String::new(),
        resolved_launcher_id: String::new(),
        expiration: 0,
        slot_coin_id: String::new(),
        slot_confirmation_height: 0,
        resolved_coin_id: String::new(),
        resolved_confirmation_height: 0,
        updated_height: 0,
        verified_height: 0,
        verified_timestamp: 0,
        last_verified_at: 0,
    };

    show(None);
    let unverified = f.broker.resolve(&id, with_tick(true));
    assert!(matches!(unverified, Err(ResolveError::Invalid(_))));
    show(Some(record(Some("txch1old"))));
    let unticked = f.broker.resolve(&id, with_tick(false));
    assert!(matches!(unticked, Err(ResolveError::Invalid(_))));
    assert_eq!(f.broker.resolve(&id, with_tick(true)), Ok(()));
}

#[tokio::test]
async fn failed_requests_do_not_pile_up() {
    let f = Fixture::new().await;
    for amount in 0..MAX_FAILED_RECORDS + 5 {
        let id = f.ask("send_xch", &send(&(amount + 1).to_string())).await;
        f.broker.resolve(&id, Decision::Reject).unwrap();
    }
    assert_eq!(f.broker.requests().records.len(), MAX_FAILED_RECORDS);
}

#[tokio::test]
async fn the_dialog_says_who_asks() {
    let f = Fixture::new().await;
    f.ask("send_xch", &send("1")).await;
    let pending = f.broker.pending().await.unwrap().remove(0);
    assert_eq!(pending.agent_name, "agent");
    assert!(!pending.agent_name_shared);
    assert_eq!(
        (pending.fingerprint, pending.network.as_str()),
        (f.a, "testnet11")
    );
    assert_eq!(pending.earlier, None);
    assert_eq!(pending.similar_approved_at_ms, None);

    let namesake = Agent {
        id: "agent-2".to_string(),
        ..agent(&[], WalletScope::AllWallets)
    };
    f.store().insert_agent(&namesake, "other").await.unwrap();
    assert!(f.broker.pending().await.unwrap()[0].agent_name_shared);
}

fn capabilities(keys: &[&str]) -> Value {
    json!({ "capabilities": keys })
}

impl Fixture {
    async fn let_it_ask(&self) {
        let now = self.agent().await;
        let held: Vec<_> = now.capabilities.iter().copied().collect();
        let edit = AgentEdit {
            access: custom(&held, true),
            ..now.edit()
        };
        self.edit(&edit).await;
    }

    async fn request(&self, keys: &[&str], deadline: Instant) -> Result<CallOutcome, ToolError> {
        let tool = find("request_permissions");
        self.broker
            .request_permissions(&self.me, tool, capabilities(keys), deadline)
            .await
    }

    async fn ask_for(&self, keys: &[&str]) -> String {
        match self.request(keys, soon()).await {
            Ok(CallOutcome::Waiting { request_id, .. }) => self.shown(request_id).await,
            other => panic!("the request didn't wait: {other:?}"),
        }
    }

    async fn holds(&self, capability: Capability) -> bool {
        self.agent().await.capabilities.contains(&capability)
    }

    async fn pause(&self) {
        let paused = self.store().set_agent_paused(&self.me.id, true).await;
        assert!(paused.unwrap().unwrap().paused);
        self.broker.close_agent(&self.me.id, CloseReason::Paused);
    }

    async fn resume(&self) {
        let resumed = self.store().set_agent_paused(&self.me.id, false).await;
        assert!(!resumed.unwrap().unwrap().paused);
    }
}

const CONTACTS: &str = "wallet.get_contacts";
const HANDLES: &str = "wallet.get_handles";

#[tokio::test]
async fn asking_for_permissions_needs_the_users_setting() {
    let f = Fixture::new().await;
    let refused = f.request(&[CONTACTS], soon()).await.unwrap_err();
    assert_eq!(refused.code, "permission_denied");
    assert_eq!(f.arrived(), 0);
}

#[tokio::test]
async fn approved_permissions_are_all_added() {
    let f = Fixture::new().await;
    f.let_it_ask().await;
    // It already holds the last one.
    let id = f.ask_for(&[HANDLES, CONTACTS, "wallet.send_xch"]).await;
    // The same ones in another order.
    assert_eq!(id, f.ask_for(&[CONTACTS, HANDLES]).await);

    let pending = f.broker.pending().await.unwrap().remove(0);
    let body = serde_json::to_value(&pending.body).unwrap();
    assert_eq!(body["kind"], "permissionGrants");
    let shown = body["capabilities"].as_array().unwrap();
    let shown: Vec<_> = shown.iter().map(|view| view["key"].clone()).collect();
    assert_eq!(shown, [HANDLES, CONTACTS]);

    f.broker.resolve(&id, approve()).unwrap();
    let Ok(CallOutcome::Done(result)) = f.collect(&id).await else {
        panic!("not granted");
    };
    assert_eq!(result["canRequest"], true);
    assert!(f.holds(Capability::WalletGetContacts).await);
    assert!(f.holds(Capability::WalletGetHandles).await);
    assert!(f.holds(Capability::WalletSendXch).await);

    // Now it holds them, so there's nothing to ask.
    let held = f.request(&[CONTACTS], soon()).await;
    assert!(matches!(held, Ok(CallOutcome::Done(_))));
    assert_eq!(f.arrived(), 1);

    // Once the user takes one away, it can be asked for again.
    f.set_agent(&GRANT, WalletScope::AllWallets).await;
    let again = f.ask_for(&[HANDLES, CONTACTS]).await;
    assert_ne!(again, id);
    f.broker.resolve(&again, Decision::Reject).unwrap();
    assert_eq!(f.code(&again).await, "user_denied");
    assert!(!f.holds(Capability::WalletGetContacts).await);
}

#[tokio::test]
async fn permissions_agents_cannot_have_are_refused_without_asking() {
    let f = Fixture::new().await;
    f.let_it_ask().await;
    for keys in [
        &["wallet.get_secret_key"][..],
        &["wallet.send_xch_auto_submit"],
        &["wallet.unknown"],
        &[CONTACTS, "wallet.get_secret_key"],
        &[],
    ] {
        let refused = f.request(keys, soon()).await.unwrap_err();
        assert_eq!(refused.code, "invalid_request", "{keys:?}");
    }
    let tool = find("request_permissions");
    let more = json!({ "capabilities": [CONTACTS], "walletScope": "all" });
    let refused = f
        .broker
        .request_permissions(&f.me, tool, more, soon())
        .await;
    assert_eq!(refused.unwrap_err().code, "invalid_request");
    assert_eq!(f.arrived(), 0);
}

#[tokio::test]
async fn asking_for_permissions_needs_a_wallet_in_scope() {
    let f = Fixture::new().await;
    f.let_it_ask().await;
    let only_b = WalletScope::SelectedWallets {
        fingerprints: vec![f.b],
    };
    f.set_agent(&GRANT, only_b).await;
    let refused = f.request(&[CONTACTS], soon()).await.unwrap_err();
    assert_eq!(refused.code, "wallet_not_in_scope");

    f.sage.write().await.logout(Logout {}).await.unwrap();
    let refused = f.request(&[CONTACTS], soon()).await.unwrap_err();
    assert_eq!(refused.code, "no_wallet");
    assert_eq!(f.arrived(), 0);
}

#[tokio::test]
async fn an_approval_grants_nothing_once_the_agent_may_not_ask() {
    let f = Fixture::new().await;
    f.let_it_ask().await;

    let id = f.ask_for(&[CONTACTS, "wallet.sign_coin_spends"]).await;
    // A level never lets it ask, even for something that was already waiting.
    let edit = AgentEdit {
        access: AgentAccess::Level {
            level: AccessLevel::ReadOnly,
        },
        ..f.agent().await.edit()
    };
    f.broker.check_may_add(&id).await.unwrap();
    f.edit(&edit).await;
    // The user is told why, and can still reject it.
    let told = f.broker.check_may_add(&id).await.unwrap_err();
    assert!(
        told.to_string()
            .starts_with("You gave this agent an access level")
    );
    assert_eq!(f.broker.pending().await.unwrap().len(), 1);
    f.broker.resolve(&id, approve()).unwrap();
    assert_eq!(f.code(&id).await, "permission_denied");
    let refused = f.request(&["wallet.send_xch"], soon()).await.unwrap_err();
    assert_eq!(refused.code, "permission_denied");
    assert!(refused.message.contains("access level"));

    f.set_agent(&GRANT, WalletScope::AllWallets).await;
    f.let_it_ask().await;
    let id = f.ask_for(&[CONTACTS]).await;
    f.edit(&edit).await;
    let told = f.broker.check_may_add(&id).await.unwrap_err();
    assert!(told.to_string().starts_with("This agent already has"));
    f.broker.resolve(&id, Decision::Reject).unwrap();

    f.set_agent(&GRANT, WalletScope::AllWallets).await;
    let refused = f.request(&[CONTACTS], soon()).await.unwrap_err();
    assert_eq!(refused.code, "permission_denied");
    assert!(!refused.message.contains("access level"));

    f.let_it_ask().await;
    let id = f.ask_for(&[CONTACTS]).await;
    let edit = AgentEdit {
        access: custom(&GRANT, false),
        ..f.agent().await.edit()
    };
    f.edit(&edit).await;
    let told = f.broker.check_may_add(&id).await.unwrap_err();
    assert!(
        told.to_string()
            .starts_with("You stopped this agent from asking")
    );
    f.broker.resolve(&id, Decision::Reject).unwrap();
    assert_eq!(f.code(&id).await, "user_denied");

    f.let_it_ask().await;
    let id = f.ask_for(&[CONTACTS]).await;
    let only_b = WalletScope::SelectedWallets {
        fingerprints: vec![f.b],
    };
    f.set_agent(&GRANT, only_b).await;
    f.broker.resolve(&id, approve()).unwrap();
    assert_eq!(f.code(&id).await, "wallet_not_in_scope");

    f.set_agent(&GRANT, WalletScope::AllWallets).await;
    let id = f.ask_for(&[CONTACTS]).await;
    f.pause().await;
    assert_eq!(
        f.broker.resolve(&id, approve()),
        Err(ResolveError::NotWaiting)
    );
    f.resume().await;
    assert_eq!(f.code(&id).await, "agent_paused");
    assert!(!f.holds(Capability::WalletGetContacts).await);

    let id = f.ask_for(&[CONTACTS]).await;
    f.store()
        .set_agent_token_hash("agent-1", "new")
        .await
        .unwrap();
    f.broker.resolve(&id, approve()).unwrap();
    assert_eq!(f.code(&id).await, "unauthorized");
    assert!(!f.holds(Capability::WalletGetContacts).await);
}

#[tokio::test]
async fn an_edit_made_while_permissions_are_asked_for_is_kept() {
    let f = Fixture::new().await;
    f.let_it_ask().await;
    let id = f.ask_for(&[CONTACTS]).await;
    f.set_agent(&[Capability::WalletGetVersion], WalletScope::AllWallets)
        .await;
    f.broker.resolve(&id, approve()).unwrap();
    f.collect(&id).await.unwrap();
    assert_eq!(
        f.agent().await.capabilities,
        [Capability::WalletGetVersion, Capability::WalletGetContacts].into()
    );
}

#[tokio::test]
async fn pausing_ends_all_of_one_agents_requests() {
    let f = Fixture::new().await;
    let other = Agent {
        id: "agent-2".to_string(),
        ..agent(&GRANT, WalletScope::AllWallets)
    };
    f.store().insert_agent(&other, "other").await.unwrap();
    let other = AgentRef {
        id: other.id,
        token_hash: "other".to_string(),
    };
    let theirs = f.broker.call(&other, find("send_xch"), send("1"), soon());
    let Ok(CallOutcome::Waiting { request_id, .. }) = theirs.await else {
        panic!("the other agent's request didn't wait");
    };
    let mine = [
        f.ask("send_xch", &send("1")).await,
        f.ask("sign_message", &f.message("hi").await).await,
    ];

    f.pause().await;
    assert_eq!(f.waiting().await, [request_id]);
    for id in &mine {
        assert_eq!(f.code(id).await, "agent_paused");
    }
    let refused = f.call("send_xch", &send("2"), soon()).await;
    assert_eq!(refused.unwrap_err().code, "agent_paused");
    assert_eq!(
        f.broker.agent(&f.me).await.unwrap_err().code,
        "agent_paused"
    );

    f.resume().await;
    assert_eq!(f.code(&mine[0]).await, "agent_paused");
    f.ask("send_xch", &send("1")).await;
}

#[tokio::test]
async fn an_agent_paused_while_it_asks_opens_no_dialog() {
    let f = Fixture::new().await;
    f.let_it_ask().await;
    let wallet = f.sage.write().await;
    let request = f.request(&[CONTACTS], later());
    let pause = async {
        // Long enough for the request to wait for the wallet.
        sleep(Duration::from_millis(100)).await;
        f.pause().await;
        drop(wallet);
    };
    let (outcome, ()) = tokio::join!(request, pause);
    assert_eq!(outcome.unwrap_err().code, "agent_paused");
    assert_eq!(f.arrived(), 0);
}

#[tokio::test]
async fn resuming_does_not_revive_an_approved_call() {
    let f = Fixture::new().await;
    let id = f.ask("sign_message", &f.message("hi").await).await;
    // Keeps the approved call from getting past the gate.
    let lock = f.sage.write().await;
    f.broker.resolve(&id, approve()).unwrap();
    f.pause().await;
    f.resume().await;
    drop(lock);
    assert_eq!(f.code(&id).await, "agent_paused");
}
