use std::sync::Arc;

use sage::MakeOfferRoyalties;
use sage_api::{
    GetSecretKey, MakeOffer, SendXch, SignCoinSpends, wallet_connect::SignMessageWithPublicKey,
};
use sage_auth::{
    Approval, ApprovalChange, ApprovalRequest, CallerSource, Gate, GateError, Pending, Refusal,
    Session,
};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::{
    CallError, CallResult, MethodError, MethodOutput, MethodParams, WalletApprovalBody,
    WalletApprovalResponse, WalletCallMethod, WalletCreateOfferResult, WalletMethod,
    WalletSignCoinSpendsResult, WalletSignMessageResult, approve_send_xch, create_offer_approval,
    send_xch_approval, sign_coin_spends_approval,
};

/// A wallet call that may wait for approval. The value the user is asked about is the one that
/// runs, so the caller's request is never read again.
#[derive(Debug, Clone)]
pub enum WalletCall {
    GetSecretKey(GetSecretKey),
    SendXch(SendXch),
    SignCoinSpends(SignCoinSpends),
    SignMessage(SignMessageWithPublicKey),
    CreatePartialOffer(Box<crate::AppPartialOffer>),
    CreateOffer {
        offer: MakeOffer,
        /// What the user is shown, once `WalletCallMethod::complete` has priced them. The offer isn't
        /// made if it would pay anything else.
        royalties: MakeOfferRoyalties,
    },
}

impl WalletCall {
    /// The call as JSON, which is the same for two calls that ask for the same thing.
    pub fn to_json(&self) -> Result<Value, serde_json::Error> {
        match self {
            Self::CreatePartialOffer(call) => serde_json::to_value(&call.request),
            Self::GetSecretKey(request) => serde_json::to_value(request),
            Self::SendXch(request) => serde_json::to_value(request),
            Self::SignCoinSpends(request) => serde_json::to_value(request),
            Self::SignMessage(request) => serde_json::to_value(request),
            Self::CreateOffer { offer, royalties } => Ok(json!({
                "offer": serde_json::to_value(offer)?,
                "xch": royalties.xch,
                "cats": serde_json::to_value(&royalties.cats)?,
            })),
        }
    }

    /// Whether an approval is only good until the wallet is closed, even if it's opened again.
    pub fn needs_same_session(&self, needed: &ApprovalRequest) -> bool {
        needed.handle_wallet.is_some() || matches!(self, Self::CreatePartialOffer(_))
    }

    /// Checks that the wallet in use is still the one the approval is for.
    pub async fn check_wallet(&self, gate: &Gate, needed: &ApprovalRequest) -> Result<(), Refusal> {
        gate.lookups().check_approval_wallet(needed).await?;
        if let Self::CreatePartialOffer(offer) = self {
            let lookups = gate.lookups();
            lookups.check_partial_offer_wallet(&offer.wallet).await?;
        }
        Ok(())
    }

    /// What the user is shown.
    async fn approval_body(
        &self,
        gate: &Gate,
        needed: &ApprovalRequest,
    ) -> Result<WalletApprovalBody, MethodError> {
        match self {
            Self::CreatePartialOffer(call) => Ok(WalletApprovalBody::CreatePartialOffer {
                summary: Box::new(call.summary.clone()),
            }),
            Self::GetSecretKey(request) => Ok(WalletApprovalBody::GetSecretKey {
                fingerprint: request.fingerprint,
            }),
            Self::SendXch(request) => Ok(send_xch_approval(gate, needed, request).await),
            Self::SignCoinSpends(request) => sign_coin_spends_approval(gate, request).await,
            Self::SignMessage(request) => Ok(WalletApprovalBody::SignMessage {
                message: request.message.clone(),
                public_key: request.public_key.clone(),
            }),
            Self::CreateOffer { offer, royalties } => {
                create_offer_approval(gate, offer, royalties).await
            }
        }
    }

    /// What the user chose to change about the call.
    pub fn change(
        &self,
        method: &str,
        response: Option<&WalletApprovalResponse>,
    ) -> Result<Option<ApprovalChange>, MethodError> {
        match (self, response) {
            (Self::SendXch(request), response) => approve_send_xch(request, response).map(Some),
            (_, None) => Ok(None),
            (_, Some(_)) => Err(MethodError::invalid_request(format!(
                "{method} does not accept approval response data"
            ))),
        }
    }

    /// The call as it was approved, with what the user changed.
    pub fn approved(self, approval: &Approval) -> Result<Self, serde_json::Error> {
        Ok(match self {
            Self::SendXch(_) => Self::SendXch(SendXch::deserialize(&approval.request().request)?),
            // The user can't change these.
            call @ (Self::GetSecretKey(_)
            | Self::SignCoinSpends(_)
            | Self::SignMessage(_)
            | Self::CreatePartialOffer(_)
            | Self::CreateOffer { .. }) => call,
        })
    }

    pub async fn run(self, session: Session) -> Result<MethodOutput, GateError> {
        Ok(match self {
            Self::CreatePartialOffer(call) => {
                Box::new(crate::WalletCreatePartialOfferResult::from(
                    session
                        .make_app_partial_offer(
                            call.request,
                            &call.wallet,
                            call.summary.requested_revocation_address.is_some(),
                        )
                        .await?,
                ))
            }
            Self::GetSecretKey(request) => Box::new(session.get_secret_key(request).await?),
            Self::SendXch(request) => Box::new(session.send_xch(request).await?),
            Self::SignCoinSpends(request) => Box::new(WalletSignCoinSpendsResult::from(
                session.sign_coin_spends(request).await?,
            )),
            Self::SignMessage(request) => Box::new(WalletSignMessageResult::from(
                session.sign_message_with_public_key(request).await?,
            )),
            Self::CreateOffer { offer, royalties } => Box::new(WalletCreateOfferResult::from(
                session.make_offer_with_royalties(offer, &royalties).await?,
            )),
        })
    }
}

/// A call that ran, or one the user has to approve first.
#[expect(clippy::large_enum_variant, missing_debug_implementations)]
pub enum Started {
    Done(MethodOutput),
    NeedsApproval {
        needed: ApprovalRequest,
        body: WalletApprovalBody,
        call: WalletCall,
    },
}

/// Refuses what the caller may not do, before its request is parsed.
async fn precheck(
    gate: &Gate,
    source: &Arc<dyn CallerSource>,
    method: &dyn WalletMethod,
) -> Result<(), CallError> {
    gate.session(source.clone())
        .precheck(method.operation())
        .await
        .map_err(|err| {
            CallError::from_gate(method.name(), err, false, |err| {
                MethodError::internal_error(err.to_string())
            })
        })
}

/// Runs a method that never needs approval. The gate checks the caller again under the lock that
/// the operation runs under.
pub async fn run_wallet_method(
    gate: &Gate,
    source: Arc<dyn CallerSource>,
    method: &dyn WalletMethod,
    params: MethodParams<'_>,
) -> CallResult {
    precheck(gate, &source, method).await?;
    method.run(gate.session(source), params).await
}

/// Checks the caller and then its request, without running anything.
pub async fn prepare_wallet_call(
    gate: &Gate,
    source: &Arc<dyn CallerSource>,
    method: &dyn WalletCallMethod,
    params: MethodParams<'_>,
) -> Result<WalletCall, CallError> {
    precheck(gate, source, method).await?;
    method.call(gate, params).await
}

/// Runs the call, unless the gate says that the user has to approve it first.
pub async fn start_wallet_call(
    gate: &Gate,
    source: Arc<dyn CallerSource>,
    method: &dyn WalletCallMethod,
    params: MethodParams<'_>,
) -> Result<Started, CallError> {
    let call = prepare_wallet_call(gate, &source, method, params).await?;
    start_prepared_call(gate, source, method, call).await
}

/// [`start_wallet_call`] for a call that [`prepare_wallet_call`] returned.
pub async fn start_prepared_call(
    gate: &Gate,
    source: Arc<dyn CallerSource>,
    method: &dyn WalletCallMethod,
    call: WalletCall,
) -> Result<Started, CallError> {
    let call = method.complete(gate, call).await?;
    match Box::pin(call.clone().run(gate.session(source))).await {
        Ok(result) => Ok(Started::Done(result)),
        Err(GateError::NeedsApproval(needed)) => {
            Ok(Box::pin(ask_for_approval(gate, *needed, call)).await?)
        }
        Err(err) => Err(CallError::from_gate(method.name(), err, false, |err| {
            method.wallet_error(err)
        })),
    }
}

/// Builds what the user is shown. That reads the wallet again, so it's refused if the wallet or
/// network isn't the one the approval is for any more.
pub async fn ask_for_approval(
    gate: &Gate,
    needed: ApprovalRequest,
    call: WalletCall,
) -> Result<Started, MethodError> {
    let body = call.approval_body(gate, &needed).await;

    call.check_wallet(gate, &needed)
        .await
        .map_err(|_| MethodError::wallet_changed())?;

    Ok(Started::NeedsApproval {
        needed,
        body: body?,
        call,
    })
}

/// Runs a call that the user approved.
pub async fn finish_wallet_call<T>(
    gate: &Gate,
    source: Arc<dyn CallerSource>,
    method: &dyn WalletCallMethod,
    pending: Pending<T>,
    call: WalletCall,
    response: Option<&WalletApprovalResponse>,
    now_ms: u64,
) -> CallResult {
    let refused =
        |err| CallError::from_gate(method.name(), err, true, |err| method.wallet_error(err));

    let change = call.change(method.name(), response)?;
    let (approval, _) = pending
        .approve(change, now_ms)
        .map_err(|(refusal, _)| refused(refusal.into()))?;
    let approval = approval.ok_or_else(|| {
        MethodError::internal_error(format!(
            "{} was approved without a wallet call",
            method.name()
        ))
    })?;
    let call = call
        .approved(&approval)
        .map_err(|err| MethodError::internal_error(err.to_string()))?;
    let session = gate.session(source).with_approval(approval);

    Box::pin(call.run(session)).await.map_err(refused)
}
