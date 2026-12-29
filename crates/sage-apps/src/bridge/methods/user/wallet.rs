mod contacts;
mod create_offer;
mod events;
mod filter_unlocked_coins;
mod get_asset_balance;
mod get_asset_coins;
mod get_public_keys;
mod get_secret_key;
mod get_wallet;
mod handles;
mod read_methods;
mod send_transaction;
mod send_xch;
mod sign_coin_spends;
mod sign_message;

pub(crate) use contacts::*;
pub(crate) use create_offer::*;
pub(crate) use events::*;
pub(crate) use filter_unlocked_coins::*;
pub(crate) use get_asset_balance::*;
pub(crate) use get_asset_coins::*;
pub(crate) use get_public_keys::*;
pub(crate) use get_secret_key::*;
pub(crate) use get_wallet::*;
pub(crate) use handles::*;
pub(crate) use read_methods::*;
pub(crate) use send_transaction::*;
pub(crate) use send_xch::*;
pub(crate) use sign_coin_spends::*;
pub(crate) use sign_message::*;

use sage_auth::GateError;

use crate::{BridgeMethod, BridgeMethodHandleError, gate_error};

pub(crate) fn wallet_method_error(
    method: &dyn BridgeMethod,
    error: GateError,
) -> BridgeMethodHandleError {
    gate_error(method, error, false, |err| {
        BridgeMethodHandleError::internal_error(format!("{} failed: {err}", method.name()))
    })
}
