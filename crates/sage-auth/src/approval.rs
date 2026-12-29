use std::sync::Weak;

use sage_api::{Amount, HandleConfirmation, SendXch};
use sage_wallet::Wallet;
use serde::Deserialize;
use serde_json::Value;
use thiserror::Error;
use uuid::Uuid;

use crate::{CallerId, Refusal, is_handle};

pub const APPROVAL_TIMEOUT_MS: u64 = 180_000;
pub const MAX_PENDING_PER_CALLER: usize = 3;

/// A reopened wallet can have the same fingerprint and network. Keep its
/// identity on the host without keeping the wallet itself alive.
#[derive(Debug, Clone)]
pub struct HandleWallet(pub(crate) Weak<Wallet>);

impl PartialEq for HandleWallet {
    fn eq(&self, other: &Self) -> bool {
        self.0.ptr_eq(&other.0)
    }
}

/// What the user is asked to approve.
#[derive(Debug, Clone, PartialEq)]
pub struct ApprovalRequest {
    pub caller: CallerId,
    pub operation: &'static str,
    pub request: Value,
    /// The wallet that was open.
    pub fingerprint: Option<u32>,
    pub network: String,
    pub handle_wallet: Option<HandleWallet>,
}

/// What the user may change about a request while approving it. Everything else stays as it was
/// shown.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ApprovalChange {
    SendXch {
        /// Exactly what it pays, so it also replaces any fee rate.
        fee: u64,
        /// The address the user reviewed the recipient's handle as resolving to.
        confirmed_address: Option<String>,
    },
}

impl ApprovalChange {
    /// Refuses a change that isn't for this request.
    fn apply(self, request: &mut ApprovalRequest) -> Result<(), Refusal> {
        match self {
            Self::SendXch {
                fee,
                confirmed_address,
            } => {
                if request.operation != "send_xch" {
                    return Err(Refusal::ApprovalInvalid);
                }
                let mut send =
                    SendXch::deserialize(&request.request).map_err(|_| Refusal::ApprovalInvalid)?;
                send.fee = Amount::Number(fee);
                send.fee_per_cost = None;
                // The caller's own confirmations aren't the user's.
                send.confirmed_handles.clear();
                if let Some(address) = confirmed_address {
                    if !is_handle(&send.address) {
                        return Err(Refusal::ApprovalInvalid);
                    }
                    send.confirmed_handles.push(HandleConfirmation {
                        handle: send.address.trim().to_string(),
                        address,
                    });
                }
                request.request =
                    serde_json::to_value(send).map_err(|_| Refusal::ApprovalInvalid)?;
            }
        }
        Ok(())
    }
}

/// What an approval is for. The caller of an operation always comes from its request.
#[derive(Debug, Clone, PartialEq)]
pub enum Pendable {
    Operation(ApprovalRequest),
    /// Something other than a wallet operation.
    Other(CallerId),
}

/// Permission to run one exact request once. Not `Clone`, and only [`Pending::approve`] makes one.
#[derive(Debug)]
pub struct Approval {
    request: ApprovalRequest,
    expires_at_ms: u64,
}

impl Approval {
    /// What was approved, including what the user changed. Run exactly this.
    pub fn request(&self) -> &ApprovalRequest {
        &self.request
    }

    /// Checks that this approval covers `current`, which describes the call being made.
    pub(crate) fn check(self, current: &ApprovalRequest, now_ms: u64) -> Result<(), Refusal> {
        let approved = self.request;
        if now_ms >= self.expires_at_ms {
            return Err(Refusal::ApprovalExpired);
        }
        if approved.caller != current.caller
            || approved.operation != current.operation
            || approved.request != current.request
        {
            return Err(Refusal::ApprovalInvalid);
        }
        if approved.fingerprint != current.fingerprint
            || approved.network != current.network
            || approved.handle_wallet != current.handle_wallet
        {
            return Err(Refusal::WalletChanged);
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
#[error("this caller already has {MAX_PENDING_PER_CALLER} requests waiting for approval")]
pub struct TooManyPending;

/// Approvals waiting for the user, oldest first.
///
/// `T` is the transport's own data, such as the dialog contents and where to send the answer.
/// Times are in milliseconds since the Unix epoch, which is what the gate compares expiries with.
#[derive(Debug)]
pub struct ApprovalQueue<T> {
    pending: Vec<Pending<T>>,
}

impl<T> Default for ApprovalQueue<T> {
    fn default() -> Self {
        Self {
            pending: Vec::new(),
        }
    }
}

impl<T> ApprovalQueue<T> {
    /// A `timeout_ms` above [`APPROVAL_TIMEOUT_MS`] is shortened to it.
    pub fn insert(
        &mut self,
        subject: Pendable,
        data: T,
        now_ms: u64,
        timeout_ms: u64,
    ) -> Result<String, TooManyPending> {
        let (caller, request) = match subject {
            Pendable::Operation(request) => (request.caller.clone(), Some(request)),
            Pendable::Other(caller) => (caller, None),
        };
        let waiting = self.iter().filter(|pending| pending.caller == caller);
        if waiting.count() >= MAX_PENDING_PER_CALLER {
            return Err(TooManyPending);
        }
        let id = Uuid::new_v4().to_string();
        self.pending.push(Pending {
            id: id.clone(),
            caller,
            request,
            data,
            created_at_ms: now_ms,
            expires_at_ms: now_ms.saturating_add(timeout_ms.min(APPROVAL_TIMEOUT_MS)),
        });
        Ok(id)
    }

    /// Oldest first.
    pub fn iter(&self) -> impl Iterator<Item = &Pending<T>> {
        self.pending.iter()
    }

    pub fn take(&mut self, id: &str) -> Option<Pending<T>> {
        let index = self.pending.iter().position(|pending| pending.id == id)?;
        Some(self.pending.remove(index))
    }

    pub fn take_expired(&mut self, now_ms: u64) -> Vec<Pending<T>> {
        self.pending
            .extract_if(.., |pending| now_ms >= pending.expires_at_ms)
            .collect()
    }

    /// Oldest first.
    pub fn into_pending(self) -> Vec<Pending<T>> {
        self.pending
    }

    pub fn next_expiry(&self) -> Option<u64> {
        self.iter().map(|pending| pending.expires_at_ms).min()
    }
}

#[derive(Debug)]
pub struct Pending<T> {
    id: String,
    caller: CallerId,
    request: Option<ApprovalRequest>,
    pub data: T,
    created_at_ms: u64,
    expires_at_ms: u64,
}

impl<T> Pending<T> {
    pub fn id(&self) -> &str {
        &self.id
    }

    pub fn caller(&self) -> &CallerId {
        &self.caller
    }

    /// `None` if this isn't a wallet operation.
    pub fn request(&self) -> Option<&ApprovalRequest> {
        self.request.as_ref()
    }

    pub fn created_at_ms(&self) -> u64 {
        self.created_at_ms
    }

    pub fn expires_at_ms(&self) -> u64 {
        self.expires_at_ms
    }

    /// Refuses a `change` that isn't for this request, or that comes with no request to change.
    pub fn approve(
        self,
        change: Option<ApprovalChange>,
        now_ms: u64,
    ) -> Result<(Option<Approval>, T), (Refusal, T)> {
        if now_ms >= self.expires_at_ms {
            return Err((Refusal::ApprovalExpired, self.data));
        }
        let mut request = self.request;
        let changed = match (change, &mut request) {
            (None, _) => Ok(()),
            (Some(change), Some(request)) => change.apply(request),
            (Some(_), None) => Err(Refusal::ApprovalInvalid),
        };
        if let Err(refusal) = changed {
            return Err((refusal, self.data));
        }
        let approval = request.map(|request| Approval {
            request,
            expires_at_ms: self.expires_at_ms,
        });
        Ok((approval, self.data))
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn app(id: &str) -> CallerId {
        CallerId::App(id.to_string())
    }

    fn request(caller: CallerId) -> ApprovalRequest {
        ApprovalRequest {
            handle_wallet: None,
            caller,
            operation: "send_xch",
            request: json!({"amount": 1}),
            fingerprint: Some(1),
            network: "testnet11".to_string(),
        }
    }

    #[test]
    fn a_caller_can_have_three_waiting() {
        let mut queue = ApprovalQueue::default();
        let insert = |queue: &mut ApprovalQueue<()>, id: &str, wallet_operation: bool| {
            let subject = if wallet_operation {
                Pendable::Operation(request(app(id)))
            } else {
                Pendable::Other(app(id))
            };
            queue.insert(subject, (), 0, APPROVAL_TIMEOUT_MS)
        };

        let first = insert(&mut queue, "a", true).unwrap();
        let second = insert(&mut queue, "a", false).unwrap();
        let third = insert(&mut queue, "a", true).unwrap();
        assert_eq!(insert(&mut queue, "a", true), Err(TooManyPending));
        assert_eq!(insert(&mut queue, "a", false), Err(TooManyPending));

        let other = insert(&mut queue, "b", true).unwrap();
        let ids: Vec<_> = queue
            .iter()
            .map(|pending| pending.id().to_string())
            .collect();
        assert_eq!(ids, [first.clone(), second, third, other]);

        queue.take(&first).unwrap();
        insert(&mut queue, "a", false).unwrap();
        assert_eq!(insert(&mut queue, "a", true), Err(TooManyPending));
    }

    #[test]
    fn an_operation_counts_towards_its_requests_caller() {
        let mut queue = ApprovalQueue::default();
        let insert = |queue: &mut ApprovalQueue<()>, subject: Pendable| {
            queue.insert(subject, (), 0, APPROVAL_TIMEOUT_MS)
        };

        for _ in 0..3 {
            insert(&mut queue, Pendable::Operation(request(app("a")))).unwrap();
        }
        assert_eq!(
            insert(&mut queue, Pendable::Other(app("a"))),
            Err(TooManyPending)
        );
        insert(&mut queue, Pendable::Other(app("b"))).unwrap();
    }

    #[test]
    fn a_pending_approval_says_who_and_what_it_is_for() {
        let mut queue = ApprovalQueue::default();
        let operation = queue
            .insert(Pendable::Operation(request(app("a"))), (), 0, 1)
            .unwrap();
        let other = queue.insert(Pendable::Other(app("b")), (), 0, 1).unwrap();

        let pending = queue.take(&operation).unwrap();
        assert_eq!(pending.id(), operation);
        assert_eq!(pending.caller(), &app("a"));
        assert_eq!(pending.request(), Some(&request(app("a"))));

        let pending = queue.take(&other).unwrap();
        assert_eq!(pending.caller(), &app("b"));
        assert_eq!(pending.request(), None);
    }

    #[test]
    fn an_approval_can_only_be_taken_once() {
        let mut queue = ApprovalQueue::default();
        let id = queue
            .insert(Pendable::Other(app("a")), "data", 0, APPROVAL_TIMEOUT_MS)
            .unwrap();
        assert_eq!(queue.take(&id).unwrap().data, "data");
        assert!(queue.take(&id).is_none());
    }

    #[test]
    fn expired_approvals_are_removed_together() {
        let mut queue = ApprovalQueue::default();
        assert_eq!(queue.next_expiry(), None);
        for timeout_ms in [300, 100, 200] {
            queue
                .insert(Pendable::Other(app("a")), timeout_ms, 0, timeout_ms)
                .unwrap();
        }
        assert_eq!(queue.next_expiry(), Some(100));

        let expired: Vec<_> = queue
            .take_expired(200)
            .into_iter()
            .map(|p| p.data)
            .collect();
        assert_eq!(expired, [100, 200]);
        assert_eq!(queue.next_expiry(), Some(300));
        assert!(queue.take_expired(200).is_empty());
    }

    #[test]
    fn a_timeout_can_only_be_shortened() {
        let mut queue = ApprovalQueue::default();
        for (timeout_ms, expires_at_ms) in [
            (u64::MAX, 50 + APPROVAL_TIMEOUT_MS),
            (APPROVAL_TIMEOUT_MS - 1, 49 + APPROVAL_TIMEOUT_MS),
        ] {
            let id = queue
                .insert(Pendable::Other(app("a")), (), 50, timeout_ms)
                .unwrap();
            let pending = queue.take(&id).unwrap();
            assert_eq!(pending.created_at_ms(), 50);
            assert_eq!(pending.expires_at_ms(), expires_at_ms);
        }
    }

    #[test]
    fn approving_too_late_fails() {
        let approve_at = |now_ms| {
            let mut queue = ApprovalQueue::default();
            let id = queue
                .insert(Pendable::Operation(request(app("a"))), "data", 50, 100)
                .unwrap();
            queue.take(&id).unwrap().approve(None, now_ms)
        };

        let (approval, data) = approve_at(149).unwrap();
        assert!(approval.is_some());
        assert_eq!(data, "data");
        assert_eq!(
            approve_at(150).unwrap_err(),
            (Refusal::ApprovalExpired, "data")
        );
    }

    #[test]
    fn without_a_wallet_operation_there_is_no_approval_to_use() {
        let approve = |change| {
            let mut queue = ApprovalQueue::default();
            let id = queue
                .insert(Pendable::Other(app("a")), "data", 0, APPROVAL_TIMEOUT_MS)
                .unwrap();
            queue.take(&id).unwrap().approve(change, 0)
        };
        let (approval, data) = approve(None).unwrap();
        assert!(approval.is_none());
        assert_eq!(data, "data");
        assert_eq!(
            approve(Some(new_fee(5))).unwrap_err(),
            (Refusal::ApprovalInvalid, "data")
        );
    }

    fn new_fee(fee: u64) -> ApprovalChange {
        ApprovalChange::SendXch {
            fee,
            confirmed_address: None,
        }
    }

    fn approve_send(send: &SendXch, change: ApprovalChange) -> Result<SendXch, Refusal> {
        let mut queue = ApprovalQueue::default();
        let request = ApprovalRequest {
            request: json!(send),
            ..request(app("a"))
        };
        let id = queue
            .insert(Pendable::Operation(request.clone()), (), 0, 1)
            .unwrap();
        let pending = queue.take(&id).unwrap();
        let (approval, ()) = pending.approve(Some(change), 0).map_err(|(r, ())| r)?;
        let approved = approval.unwrap().request().clone();
        let send = SendXch::deserialize(&approved.request).unwrap();
        assert_eq!(json!(send), approved.request);
        let unchanged = ApprovalRequest {
            request: request.request.clone(),
            ..approved
        };
        assert_eq!(unchanged, request);
        Ok(send)
    }

    /// A send with every field set, so a change to any of them shows.
    fn full_send(address: &str) -> SendXch {
        SendXch {
            address: address.to_string(),
            amount: Amount::String("9007199254740993".to_string()),
            fee: Amount::String("7".to_string()),
            fee_per_cost: Some(1.1),
            deduct_fee: true,
            memos: vec!["ab".to_string()],
            clawback: Some(9),
            auto_submit: true,
            coin_ids: Some(vec!["cd".to_string()]),
            confirmed_handles: vec![HandleConfirmation {
                handle: "@alice".to_string(),
                address: "txch1caller".to_string(),
            }],
        }
    }

    #[test]
    fn a_new_fee_changes_nothing_else() {
        let send = full_send("txch1abc");
        let approved = approve_send(&send, new_fee(5)).unwrap();
        let expected = SendXch {
            fee: Amount::Number(5),
            fee_per_cost: None,
            confirmed_handles: Vec::new(),
            ..send
        };
        assert_eq!(json!(approved), json!(expected));
    }

    #[test]
    fn a_confirmed_address_is_for_the_handle_that_was_shown() {
        let change = || ApprovalChange::SendXch {
            fee: 5,
            confirmed_address: Some("txch1alice".to_string()),
        };
        let send = full_send(" @alice ");
        let approved = approve_send(&send, change()).unwrap();
        let expected = SendXch {
            fee: Amount::Number(5),
            fee_per_cost: None,
            confirmed_handles: vec![HandleConfirmation {
                handle: "@alice".to_string(),
                address: "txch1alice".to_string(),
            }],
            ..send
        };
        assert_eq!(json!(approved), json!(expected));

        assert_eq!(
            approve_send(&full_send("txch1abc"), change()).unwrap_err(),
            Refusal::ApprovalInvalid
        );
    }

    #[test]
    fn a_change_for_another_operation_is_refused() {
        // The request is a valid send, so only the operation differs.
        for (operation, body) in [
            ("bulk_send_xch", json!(full_send("txch1abc"))),
            ("send_xch", json!({"amount": 1})),
        ] {
            let mut queue = ApprovalQueue::default();
            let request = ApprovalRequest {
                operation,
                request: body,
                ..request(app("a"))
            };
            let id = queue
                .insert(Pendable::Operation(request), "data", 0, 1)
                .unwrap();
            let refused = queue.take(&id).unwrap().approve(Some(new_fee(5)), 0);
            assert_eq!(refused.unwrap_err(), (Refusal::ApprovalInvalid, "data"));
        }
    }
}
