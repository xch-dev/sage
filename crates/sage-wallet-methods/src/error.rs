use sage_auth::{GateError, Refusal};

/// A failure the method itself reports, with the same code for every caller.
#[derive(Debug, Clone)]
pub struct MethodError {
    pub code: &'static str,
    pub message: String,
}

impl MethodError {
    pub fn new(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }

    pub fn wallet_changed() -> Self {
        Self::new(
            "wallet_changed",
            "Active wallet changed since the approval was requested",
        )
    }

    pub fn invalid_request(message: impl Into<String>) -> Self {
        Self::new("invalid_request", message)
    }

    pub fn internal_error(message: impl Into<String>) -> Self {
        Self::new("internal_error", message)
    }

    /// A failure of the wallet itself that the method has no code of its own for.
    pub(crate) fn from_wallet(method: &str, error: &sage::Error) -> Self {
        let message = format!("{method} failed: {error}");
        if error.is_insufficient_funds() {
            Self::new("insufficient_funds", message)
        } else {
            Self::internal_error(message)
        }
    }
}

/// Why a call failed. Apps and agents report the gate's refusals with different codes.
#[derive(Debug)]
pub enum CallError {
    Refused {
        refusal: Refusal,
        /// Whether the user had approved the call.
        approved: bool,
    },
    Method(MethodError),
}

impl From<MethodError> for CallError {
    fn from(error: MethodError) -> Self {
        Self::Method(error)
    }
}

impl CallError {
    /// Errors from the wallet itself are the method's to report.
    pub(crate) fn from_gate(
        method: &str,
        error: GateError,
        approved: bool,
        wallet_error: impl FnOnce(sage::Error) -> MethodError,
    ) -> Self {
        match error {
            GateError::Refused(refusal) => Self::Refused { refusal, approved },
            GateError::Wallet(error) => wallet_error(error).into(),
            GateError::NeedsApproval(_) => {
                MethodError::internal_error(format!("{method} requires approval")).into()
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use chia_wallet_sdk::utils::CoinSelectionError;
    use sage_wallet::{CoinSelectionAsset, WalletError};

    use super::*;

    #[test]
    fn a_shortfall_has_its_own_code() {
        let short = |error| {
            sage::Error::Wallet(WalletError::InsufficientCoins {
                asset: CoinSelectionAsset::Xch,
                needed: 2,
                available: 1,
                error,
            })
        };
        for (error, code) in [
            (WalletError::InsufficientFunds.into(), "insufficient_funds"),
            (
                short(CoinSelectionError::InsufficientBalance(1)),
                "insufficient_funds",
            ),
            (
                short(CoinSelectionError::NoSpendableCoins),
                "insufficient_funds",
            ),
            (
                short(CoinSelectionError::ExceededMaxCoins),
                "internal_error",
            ),
            (sage::Error::NotLoggedIn, "internal_error"),
        ] {
            let error = MethodError::from_wallet("wallet.sendXch", &error);
            assert_eq!(error.code, code, "{}", error.message);
            assert!(error.message.starts_with("wallet.sendXch failed: "));
        }
    }

    #[test]
    fn wallet_errors_are_the_methods_to_report() {
        let error = GateError::Wallet(sage::Error::NotLoggedIn);
        let error = CallError::from_gate("wallet.getCoins", error, false, |err| {
            MethodError::new("internal_error", format!("mine: {err}"))
        });
        let CallError::Method(error) = error else {
            panic!("not the method's error");
        };
        assert!(error.message.starts_with("mine: "));
    }
}
