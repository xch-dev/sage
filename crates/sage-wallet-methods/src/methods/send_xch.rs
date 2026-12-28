use async_trait::async_trait;
use chia_wallet_sdk::utils::Address;
use sage::parse_memos;
use sage_api::{
    Amount, GetNetwork, HandleConfirmation, RecipientErrorKind, ResolveHandle, SendXch,
};
use serde::{Deserialize, Serialize};
use specta::Type;
use utoipa::ToSchema;

use crate::{
    CallError, MAX_EXPIRES_AT_SECOND, MethodError, MethodParams, WalletApprovalBody,
    WalletApprovalResponse, WalletCall, WalletCallMethod, WalletMethod, WalletSendXchHandle,
    network::xch_ticker, now_seconds,
};
use sage_auth::Gate;

#[derive(Debug, Clone, Copy)]
pub struct WalletSendXch;

#[derive(Debug, Clone, Serialize, Deserialize, Type, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct WalletSendXchParams {
    /// An address, or an XCHandles handle written as `@handle`. Sending to a handle always
    /// asks the user for approval, so that they can review the verified address it resolves
    /// to. It fails with `recipient_changed` if the handle changed since it was last sent to
    /// and the user didn't confirm the new address, or `recipient_unresolved` if it can't be
    /// verified.
    pub address: String,
    pub amount: String,
    pub fee: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub memos: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub clawback: Option<u64>,
}

/// Whether the recipient is an XCHandles handle, which is resolved by Sage.
fn is_handle_recipient(request: &SendXch) -> bool {
    request.address.trim().starts_with('@')
}

/// The send with the fee the user chose, and the address they reviewed a handle as resolving to.
pub(crate) fn approve_send_xch(
    mut request: SendXch,
    response: Option<&WalletApprovalResponse>,
) -> Result<SendXch, MethodError> {
    // It can pass while the user decides.
    validate_clawback(request.clawback, now_seconds())?;
    let Some(WalletApprovalResponse::SendXch(response)) = response else {
        return Err(MethodError::invalid_request(
            "An approved send XCH request requires a selected fee",
        ));
    };

    let fee = Some(&response.selected_fee)
        .filter(|fee| fee.bytes().all(|byte| byte.is_ascii_digit()))
        .and_then(|fee| fee.parse().ok())
        .ok_or_else(|| {
            MethodError::invalid_request("The selected fee must be an integer number of mojos")
        })?;
    request.fee = Amount::Number(fee);

    if is_handle_recipient(&request)
        && let Some(address) = response.confirmed_address.clone()
    {
        request.confirmed_handles.push(HandleConfirmation {
            handle: request.address.trim().to_string(),
            address,
        });
    }

    Ok(request)
}

/// Shows the send, and what a handle recipient resolves to now.
pub(crate) async fn send_xch_approval(gate: &Gate, request: &SendXch) -> WalletApprovalBody {
    let handle = if is_handle_recipient(request) {
        let resolved = gate
            .lookups()
            .resolve_handle(ResolveHandle {
                handle: request.address.trim().to_string(),
            })
            .await;

        Some(Box::new(match resolved {
            Ok(response) => WalletSendXchHandle {
                record: Some(response.handle),
                error: None,
            },
            Err(error) => WalletSendXchHandle {
                record: None,
                error: Some(error.to_string()),
            },
        }))
    } else {
        None
    };

    WalletApprovalBody::SendXch {
        summary: request.into(),
        ticker: xch_ticker(gate).await,
        handle,
    }
}

fn amount_text(amount: &Amount) -> String {
    match amount {
        Amount::Number(number) => number.to_string(),
        Amount::String(text) => text.clone(),
    }
}

impl From<&SendXch> for WalletSendXchParams {
    fn from(request: &SendXch) -> Self {
        Self {
            address: request.address.clone(),
            amount: amount_text(&request.amount),
            fee: amount_text(&request.fee),
            memos: Some(request.memos.clone()).filter(|memos| !memos.is_empty()),
            clawback: request.clawback,
        }
    }
}

/// The coins go to a clawback puzzle even if its time has passed, so it couldn't be taken back and a
/// recipient that doesn't know about clawbacks wouldn't see the payment.
fn validate_clawback(clawback: Option<u64>, now: u64) -> Result<(), MethodError> {
    match clawback {
        Some(until) if until <= now => Err(MethodError::invalid_request(format!(
            "The clawback time has passed: {until}; omit it to send without a clawback"
        ))),
        Some(until) if until > MAX_EXPIRES_AT_SECOND => Err(MethodError::invalid_request(format!(
            "The clawback time is after the year 9999: {until}"
        ))),
        _ => Ok(()),
    }
}

/// Refuses what couldn't be sent, so that the user is never asked about it. An invalid fee is only
/// a suggestion, and a handle is resolved for the user to review.
async fn validate(gate: &Gate, request: &SendXch) -> Result<(), MethodError> {
    if !is_handle_recipient(request) {
        let address = Address::decode(&request.address)
            .map_err(|err| MethodError::invalid_request(format!("Invalid address: {err}")))?;
        let network = gate.lookups().get_network(GetNetwork {}).await;
        let network = network.map_err(|err| MethodError::internal_error(err.to_string()))?;
        let prefix = network.network.prefix();
        if address.prefix != prefix {
            return Err(MethodError::invalid_request(format!(
                "Invalid address: {} addresses start with {prefix}",
                network.network.name
            )));
        }
    }
    if request.amount.to_u64().is_none() {
        return Err(MethodError::invalid_request(
            "The amount must be an integer number of mojos",
        ));
    }
    validate_clawback(request.clawback, now_seconds())?;
    parse_memos(request.memos.clone())
        .map_err(|err| MethodError::invalid_request(format!("Memos must be hex: {err}")))?;
    Ok(())
}

fn parse_amount(value: String) -> Amount {
    match value.parse::<u64>() {
        Ok(number) => Amount::Number(number),
        Err(_) => Amount::String(value),
    }
}

impl From<WalletSendXchParams> for SendXch {
    fn from(v: WalletSendXchParams) -> Self {
        Self {
            address: v.address,
            amount: parse_amount(v.amount),
            fee: parse_amount(v.fee),
            memos: v.memos.unwrap_or_default(),
            clawback: v.clawback,
            auto_submit: true,
            coin_ids: None,
            confirmed_handles: Vec::new(),
            fee_per_cost: None,
            deduct_fee: false,
        }
    }
}

#[async_trait]
impl WalletMethod for WalletSendXch {
    fn name(&self) -> &'static str {
        "wallet.sendXch"
    }

    fn operation(&self) -> &'static str {
        "send_xch"
    }

    fn call_method(&self) -> Option<&dyn WalletCallMethod> {
        Some(self)
    }
}

#[async_trait]
impl WalletCallMethod for WalletSendXch {
    async fn call(&self, gate: &Gate, params: MethodParams<'_>) -> Result<WalletCall, CallError> {
        let params: WalletSendXchParams = params.required(self.name())?;
        let request = params.into();
        validate(gate, &request).await?;
        Ok(WalletCall::SendXch(request))
    }

    /// Apps can tell a handle which changed hands, which the user has to confirm in Sage, from one
    /// which couldn't be resolved.
    fn wallet_error(&self, error: sage::Error) -> MethodError {
        let message = || format!("{} failed: {error}", self.name());

        match error.recipient_errors() {
            Some(errors)
                if errors
                    .iter()
                    .any(|error| error.kind == RecipientErrorKind::Changed) =>
            {
                MethodError::new("recipient_changed", message())
            }
            Some(_) => MethodError::new("recipient_unresolved", message()),
            None => MethodError::from_wallet(self.name(), &error),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::WalletSendXchApprovalResponse;

    fn send(address: &str) -> SendXch {
        WalletSendXchParams {
            address: address.to_string(),
            amount: "123".to_string(),
            fee: "9000".to_string(),
            memos: Some(vec!["reviewed-memo".to_string()]),
            clawback: Some(4_000_000_000),
        }
        .into()
    }

    fn approval_response(selected_fee: &str) -> WalletApprovalResponse {
        WalletApprovalResponse::SendXch(WalletSendXchApprovalResponse {
            selected_fee: selected_fee.to_string(),
            confirmed_address: None,
        })
    }

    #[test]
    fn selected_fee_replaces_app_suggestion_and_nothing_else() {
        let request = approve_send_xch(send("reviewed-address"), Some(&approval_response("0")))
            .expect("selected zero fee should be accepted");
        let summary = WalletSendXchParams::from(&request);

        assert_eq!(summary.address, "reviewed-address");
        assert_eq!(summary.amount, "123");
        assert_eq!(summary.fee, "0");
        assert_eq!(summary.memos, Some(vec!["reviewed-memo".to_string()]));
        assert_eq!(summary.clawback, Some(4_000_000_000));
        assert!(request.auto_submit && request.confirmed_handles.is_empty());
    }

    #[test]
    fn a_clawback_has_to_be_in_the_future() {
        let now = 1_800_000_000;
        for refused in [0, 1, now, MAX_EXPIRES_AT_SECOND + 1, u64::MAX] {
            assert!(validate_clawback(Some(refused), now).is_err(), "{refused}");
        }
        for allowed in [None, Some(now + 1), Some(MAX_EXPIRES_AT_SECOND)] {
            assert!(validate_clawback(allowed, now).is_ok(), "{allowed:?}");
        }
    }

    #[test]
    fn a_clawback_that_passes_while_waiting_cannot_be_approved() {
        let mut request = send("reviewed-address");
        request.clawback = Some(now_seconds());
        assert!(approve_send_xch(request, Some(&approval_response("0"))).is_err());
    }

    #[test]
    fn selected_fee_is_canonicalized_without_losing_large_values() {
        let response = approval_response("00018446744073709551615");
        let request = approve_send_xch(send("reviewed-address"), Some(&response))
            .expect("u64 max fee should be accepted");

        assert_eq!(request.fee.to_u64(), Some(u64::MAX));
    }

    #[test]
    fn confirmed_address_only_applies_to_handle_recipients() {
        let response = WalletApprovalResponse::SendXch(WalletSendXchApprovalResponse {
            selected_fee: "0".to_string(),
            confirmed_address: Some("xch1reviewed".to_string()),
        });

        let request = approve_send_xch(send("reviewed-address"), Some(&response))
            .expect("approval should be accepted");
        assert!(request.confirmed_handles.is_empty());

        let request = approve_send_xch(send(" @alice"), Some(&response))
            .expect("approval should be accepted");
        assert_eq!(request.confirmed_handles.len(), 1);
        assert_eq!(request.confirmed_handles[0].handle, "@alice");
        assert_eq!(request.confirmed_handles[0].address, "xch1reviewed");
    }

    #[test]
    fn approved_send_xch_requires_a_selected_fee() {
        let error = approve_send_xch(send("reviewed-address"), None)
            .expect_err("app suggestion must not be used as a fallback");

        assert!(error.message.contains("requires a selected fee"));
    }

    #[test]
    fn invalid_selected_fees_are_rejected() {
        for fee in ["", "-1", "+1", "1.5", "1e3", " 1", "18446744073709551616"] {
            let response = approval_response(fee);
            assert!(
                approve_send_xch(send("reviewed-address"), Some(&response)).is_err(),
                "fee {fee:?} should be rejected"
            );
        }
    }

    #[test]
    fn approval_response_rejects_non_fee_fields() {
        let error = serde_json::from_value::<WalletApprovalResponse>(serde_json::json!({
            "kind": "sendXch",
            "response": {
                "selectedFee": "0",
                "address": "attacker-controlled-address"
            }
        }))
        .expect_err("approval responses must reject fields outside their typed variant");

        assert!(error.to_string().contains("unknown field"));
    }
}
