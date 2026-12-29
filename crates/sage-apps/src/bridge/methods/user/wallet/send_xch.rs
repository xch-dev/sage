use async_trait::async_trait;
use sage_api::{Amount, RecipientErrorKind, ResolveHandle, SendXch};
use serde::{Deserialize, Serialize};
use specta::Type;

use crate::{
    BridgeMethod, BridgeMethodCapability, BridgeMethodHandleError, RustBridgeApprovalBody,
    RustBridgeApprovalResponse, RustBridgeRequest, WalletCall, WalletCallMethod,
    WalletSendXchHandle, parse_required_params,
};
use sage_auth::{ApprovalChange, Gate};

#[derive(Debug, Clone, Copy)]
pub struct WalletSendXch;

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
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

/// The fee the user chose, and the address they reviewed a handle as resolving to.
pub(crate) fn approve_send_xch(
    request: &SendXch,
    response: Option<&RustBridgeApprovalResponse>,
) -> Result<ApprovalChange, BridgeMethodHandleError> {
    let Some(RustBridgeApprovalResponse::SendXch(response)) = response else {
        return Err(BridgeMethodHandleError::invalid_request(
            "An approved send XCH request requires a selected fee",
        ));
    };

    let fee = Some(&response.selected_fee)
        .filter(|fee| fee.bytes().all(|byte| byte.is_ascii_digit()))
        .and_then(|fee| fee.parse().ok())
        .ok_or_else(|| {
            BridgeMethodHandleError::invalid_request(
                "The selected fee must be an integer number of mojos",
            )
        })?;

    Ok(ApprovalChange::SendXch {
        fee,
        // An address was already reviewed as it is.
        confirmed_address: response
            .confirmed_address
            .clone()
            .filter(|_| is_handle_recipient(request)),
    })
}

/// Shows the send, and what a handle recipient resolves to now.
pub(crate) async fn send_xch_approval(gate: &Gate, request: &SendXch) -> RustBridgeApprovalBody {
    let handle = if is_handle_recipient(request) {
        let resolved = gate
            .owner()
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

    RustBridgeApprovalBody::SendXch {
        summary: request.into(),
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
impl BridgeMethod for WalletSendXch {
    fn name(&self) -> &'static str {
        "wallet.sendXch"
    }

    fn capability(&self) -> BridgeMethodCapability {
        BridgeMethodCapability::Wallet("send_xch")
    }

    fn wallet_call(&self) -> Option<&dyn WalletCallMethod> {
        Some(self)
    }
}

#[async_trait]
impl WalletCallMethod for WalletSendXch {
    async fn call(
        &self,
        _gate: &Gate,
        request: &RustBridgeRequest,
    ) -> Result<WalletCall, BridgeMethodHandleError> {
        let params: WalletSendXchParams = parse_required_params(self, request)?;
        Ok(WalletCall::SendXch(params.into()))
    }

    /// Apps can tell a handle which changed hands, which the user has to confirm in Sage, from one
    /// which couldn't be resolved.
    fn wallet_error(&self, error: sage::Error) -> BridgeMethodHandleError {
        let message = format!("{} failed: {error}", self.name());

        match error.recipient_errors() {
            Some(errors)
                if errors
                    .iter()
                    .any(|error| error.kind == RecipientErrorKind::Changed) =>
            {
                BridgeMethodHandleError::new("recipient_changed", message)
            }
            Some(_) => BridgeMethodHandleError::new("recipient_unresolved", message),
            None => BridgeMethodHandleError::internal_error(message),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn send(address: &str) -> SendXch {
        WalletSendXchParams {
            address: address.to_string(),
            amount: "123".to_string(),
            fee: "9000".to_string(),
            memos: Some(vec!["reviewed-memo".to_string()]),
            clawback: Some(42),
        }
        .into()
    }

    fn approval_response(selected_fee: &str) -> RustBridgeApprovalResponse {
        RustBridgeApprovalResponse::SendXch(crate::WalletSendXchApprovalResponse {
            selected_fee: selected_fee.to_string(),
            confirmed_address: None,
        })
    }

    /// What the user's response changes, as the fee and the confirmed address.
    fn change(
        address: &str,
        response: &RustBridgeApprovalResponse,
    ) -> Result<(u64, Option<String>), BridgeMethodHandleError> {
        let ApprovalChange::SendXch {
            fee,
            confirmed_address,
        } = approve_send_xch(&send(address), Some(response))?;
        Ok((fee, confirmed_address))
    }

    #[test]
    fn selected_fee_is_canonicalized_without_losing_large_values() {
        let expected = [("0", 0), ("00018446744073709551615", u64::MAX)];
        for (selected, fee) in expected {
            let change = change("reviewed-address", &approval_response(selected)).unwrap();
            assert_eq!(change, (fee, None));
        }
    }

    #[test]
    fn confirmed_address_only_applies_to_handle_recipients() {
        let response = RustBridgeApprovalResponse::SendXch(crate::WalletSendXchApprovalResponse {
            selected_fee: "0".to_string(),
            confirmed_address: Some("xch1reviewed".to_string()),
        });

        assert_eq!(change("reviewed-address", &response).unwrap(), (0, None));
        assert_eq!(
            change(" @alice", &response).unwrap(),
            (0, Some("xch1reviewed".to_string()))
        );
    }

    #[test]
    fn approved_send_xch_requires_a_selected_fee() {
        let error = approve_send_xch(&send("reviewed-address"), None)
            .expect_err("app suggestion must not be used as a fallback");

        assert!(error.message.contains("requires a selected fee"));
    }

    #[test]
    fn invalid_selected_fees_are_rejected() {
        for fee in ["", "-1", "+1", "1.5", "1e3", " 1", "18446744073709551616"] {
            let response = approval_response(fee);
            assert!(
                change("reviewed-address", &response).is_err(),
                "fee {fee:?} should be rejected"
            );
        }
    }

    #[test]
    fn approval_response_rejects_non_fee_fields() {
        let error = serde_json::from_value::<RustBridgeApprovalResponse>(serde_json::json!({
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
