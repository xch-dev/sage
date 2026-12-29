use async_trait::async_trait;
use sage_api::{
    CheckAddress, GetCoins, GetCoinsByIds, GetDerivations, GetPendingTransactions,
    GetSpendableCoinCount, GetSyncStatus, GetTransaction, GetTransactions, GetVersion,
    GetXchUsdPrice,
};
use sage_auth::Session;

use crate::{CallError, CallResult, MethodError, MethodParams, WalletMethod};

macro_rules! define_wallet_read_no_params_method {
    ($struct_name:ident, $method_name:expr, $request_ident:ident, $handler:ident) => {
        #[derive(Debug, Clone, Copy)]
        pub struct $struct_name;

        #[async_trait]
        impl WalletMethod for $struct_name {
            fn name(&self) -> &'static str {
                $method_name
            }

            fn operation(&self) -> &'static str {
                stringify!($handler)
            }

            async fn run(&self, session: Session, _params: MethodParams<'_>) -> CallResult {
                let result = session.$handler($request_ident {}).await.map_err(|err| {
                    CallError::from_gate(self.name(), err, false, |err| {
                        MethodError::internal_error(format!(
                            "failed to execute {}: {err}",
                            self.name()
                        ))
                    })
                })?;

                Ok(Box::new(result))
            }
        }
    };
}

macro_rules! define_wallet_read_params_method {
    ($struct_name:ident, $method_name:expr, $request_ty:ty, $handler:ident) => {
        #[derive(Debug, Clone, Copy)]
        pub struct $struct_name;

        #[async_trait]
        impl WalletMethod for $struct_name {
            fn name(&self) -> &'static str {
                $method_name
            }

            fn operation(&self) -> &'static str {
                stringify!($handler)
            }

            async fn run(&self, session: Session, params: MethodParams<'_>) -> CallResult {
                let params: $request_ty = params.required(self.name())?;

                let result = session.$handler(params).await.map_err(|err| {
                    CallError::from_gate(self.name(), err, false, |err| {
                        MethodError::internal_error(format!(
                            "failed to execute {}: {err}",
                            self.name()
                        ))
                    })
                })?;

                Ok(Box::new(result))
            }
        }
    };
}

define_wallet_read_no_params_method!(
    WalletGetSyncStatus,
    "wallet.getSyncStatus",
    GetSyncStatus,
    get_sync_status
);

define_wallet_read_no_params_method!(
    WalletGetVersion,
    "wallet.getVersion",
    GetVersion,
    get_version
);

define_wallet_read_no_params_method!(
    WalletGetPendingTransactions,
    "wallet.getPendingTransactions",
    GetPendingTransactions,
    get_pending_transactions
);

define_wallet_read_no_params_method!(
    WalletGetXchUsdPrice,
    "wallet.getXchUsdPrice",
    GetXchUsdPrice,
    get_xch_usd_price
);

define_wallet_read_params_method!(
    WalletCheckAddress,
    "wallet.checkAddress",
    CheckAddress,
    check_address
);

define_wallet_read_params_method!(
    WalletGetDerivations,
    "wallet.getDerivations",
    GetDerivations,
    get_derivations
);

define_wallet_read_params_method!(
    WalletGetSpendableCoinCount,
    "wallet.getSpendableCoinCount",
    GetSpendableCoinCount,
    get_spendable_coin_count
);

define_wallet_read_params_method!(
    WalletGetCoinsByIds,
    "wallet.getCoinsByIds",
    GetCoinsByIds,
    get_coins_by_ids
);

define_wallet_read_params_method!(WalletGetCoins, "wallet.getCoins", GetCoins, get_coins);

define_wallet_read_params_method!(
    WalletGetTransaction,
    "wallet.getTransaction",
    GetTransaction,
    get_transaction
);

define_wallet_read_params_method!(
    WalletGetTransactions,
    "wallet.getTransactions",
    GetTransactions,
    get_transactions
);
