mod contacts;
mod create_offer;
mod create_partial_offer;
mod filter_unlocked_coins;
mod get_asset_balance;
mod get_asset_coins;
mod get_public_keys;
mod get_secret_key;
mod get_token_names;
mod get_wallet;
mod handles;
mod read_methods;
mod send_transaction;
mod send_xch;
mod sign_coin_spends;
mod sign_message;

pub use contacts::*;
pub use create_offer::*;
pub use create_partial_offer::*;
pub use filter_unlocked_coins::*;
pub use get_asset_balance::*;
pub use get_asset_coins::*;
pub use get_public_keys::*;
pub use get_secret_key::*;
pub use get_token_names::*;
pub use get_wallet::*;
pub use handles::*;
pub use read_methods::*;
pub use send_transaction::*;
pub use send_xch::*;
pub use sign_coin_spends::*;
pub use sign_message::*;

use crate::WalletMethod;

/// Every wallet method, in the order the policy table groups them.
pub fn wallet_methods() -> &'static [&'static dyn WalletMethod] {
    &[
        &WalletGetWallet,
        &WalletGetSecretKey,
        &WalletGetPublicKeys,
        &WalletFilterUnlockedCoins,
        &WalletGetAssetCoins,
        &WalletGetAssetBalance,
        &WalletGetTokenNames,
        &WalletSignCoinSpends,
        &WalletSignMessage,
        &WalletSendTransaction,
        &WalletCreateOffer,
        &WalletCreatePartialOffer,
        &WalletSendXch,
        &WalletGetSyncStatus,
        &WalletGetVersion,
        &WalletGetPendingTransactions,
        &WalletGetXchUsdPrice,
        &WalletCheckAddress,
        &WalletGetDerivations,
        &WalletGetSpendableCoinCount,
        &WalletGetCoinsByIds,
        &WalletGetCoins,
        &WalletGetTransaction,
        &WalletGetTransactions,
        &WalletResolveHandle,
        &WalletGetHandle,
        &WalletGetHandles,
        &WalletLookupAddressHandles,
        &WalletGetContacts,
        &WalletLookupAddressContacts,
    ]
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use sage_auth::{Access, policy_for};

    use super::*;

    #[test]
    fn all_wallet_methods_are_listed_once() {
        let names: BTreeSet<_> = wallet_methods().iter().map(|m| m.name()).collect();
        assert_eq!((names.len(), wallet_methods().len()), (29, 29));
        for method in wallet_methods() {
            let policy = policy_for(method.operation());
            assert!(matches!(policy, Some(Access::Grant(_))), "{method:?}");
        }
    }
}
