use std::any::Any;

use sage_api::{
    AddContactResponse, ContactRecord, GetContactResponse, GetContactsResponse, GetHandleResponse,
    GetWalletsResponse, HandleRecord, ImportContactsResponse, LookupAddressContactsResponse,
    ResolveHandleResponse, UpdateContactResponse,
};
use serde_json::{Map, Value};

use crate::Caller;

fn object(request: &Value) -> Result<&Map<String, Value>, &'static str> {
    request.as_object().ok_or("the request must be an object")
}

/// Refuses anything but an absent or `false` flag, so an unexpected type fails closed.
fn flag_off(request: &Map<String, Value>, key: &str) -> bool {
    matches!(request.get(key), None | Some(Value::Bool(false)))
}

pub(crate) fn check_get_handles(request: &Value) -> Result<(), &'static str> {
    let request = object(request)?;
    if !flag_off(request, "refresh") {
        return Err("refreshing handles needs a network lookup");
    }
    // Any mode not listed here, including a future one, is refused.
    let filter_ok = match request.get("filter") {
        None => true,
        Some(Value::String(mode)) => matches!(mode.as_str(), "all" | "owned"),
        Some(_) => false,
    };
    if !filter_ok {
        return Err("only all or owned handles can be listed");
    }
    Ok(())
}

pub(crate) fn check_sign_coin_spends(request: &Value) -> Result<(), &'static str> {
    if !flag_off(object(request)?, "auto_submit") {
        return Err("permission to sign is not permission to submit");
    }
    Ok(())
}

/// The ID becomes part of a file path, so it can't contain separators, dots or a drive.
pub(crate) fn check_get_user_theme(request: &Value) -> Result<(), &'static str> {
    match object(request)?.get("nft_id") {
        Some(Value::String(id)) if id.chars().all(|c| c.is_ascii_alphanumeric()) => Ok(()),
        _ => Err("invalid NFT ID"),
    }
}

/// Whether an address is a plain address and not an `@handle`, whose owner can change.
pub(crate) fn is_plain_address(request: &Value) -> bool {
    request["address"]
        .as_str()
        .is_some_and(|address| !address.trim().starts_with('@'))
}

/// Whether any part of a request could be an `@handle`. Memos are free text, so they don't count,
/// but any other field does, including ones added later.
pub(crate) fn names_handle(request: &Value) -> bool {
    match request {
        Value::String(text) => text.trim().starts_with('@'),
        Value::Array(values) => values.iter().any(names_handle),
        Value::Object(fields) => fields.iter().any(|(key, value)| match key.as_str() {
            "memos" => false,
            "confirmed_handles" => value.as_array().is_none_or(|handles| !handles.is_empty()),
            _ => names_handle(value),
        }),
        _ => false,
    }
}

fn hide_history(record: &mut HandleRecord) {
    record.previous_address = None;
    record.last_sent_address = None;
    record.changed_from = None;
}

fn hide_in_contact(contact: &mut ContactRecord) {
    if let Some(resolution) = &mut contact.resolution {
        hide_history(resolution);
    }
}

/// Runs `f` on the response if it is a `T`.
fn with<T: Any>(response: &mut dyn Any, f: impl FnOnce(&mut T)) -> bool {
    response.downcast_mut::<T>().map(f).is_some()
}

pub(crate) fn hide_handle_history_resolve(_: &Caller, response: &mut dyn Any) -> bool {
    with::<ResolveHandleResponse>(response, |r| hide_history(&mut r.handle))
}

pub(crate) fn hide_handle_history_get(_: &Caller, response: &mut dyn Any) -> bool {
    with::<GetHandleResponse>(response, |r| hide_history(&mut r.handle))
}

pub(crate) fn hide_handle_history_contacts(_: &Caller, response: &mut dyn Any) -> bool {
    with::<GetContactsResponse>(response, |r| {
        r.contacts.iter_mut().for_each(hide_in_contact);
    })
}

pub(crate) fn hide_handle_history_contact(_: &Caller, response: &mut dyn Any) -> bool {
    with::<GetContactResponse>(response, |r| hide_in_contact(&mut r.contact))
}

pub(crate) fn hide_handle_history_lookup(_: &Caller, response: &mut dyn Any) -> bool {
    with::<LookupAddressContactsResponse>(response, |r| {
        r.results
            .iter_mut()
            .flat_map(|result| result.contacts.iter_mut())
            .for_each(hide_in_contact);
    })
}

pub(crate) fn hide_handle_history_add(_: &Caller, response: &mut dyn Any) -> bool {
    with::<AddContactResponse>(response, |r| hide_in_contact(&mut r.contact))
}

pub(crate) fn hide_handle_history_update(_: &Caller, response: &mut dyn Any) -> bool {
    with::<UpdateContactResponse>(response, |r| hide_in_contact(&mut r.contact))
}

pub(crate) fn hide_handle_history_import(_: &Caller, response: &mut dyn Any) -> bool {
    with::<ImportContactsResponse>(response, |r| {
        r.added.iter_mut().for_each(hide_in_contact);
    })
}

pub(crate) fn filter_wallets(caller: &Caller, response: &mut dyn Any) -> bool {
    with::<GetWalletsResponse>(response, |r| {
        r.wallets
            .retain(|wallet| caller.wallet_scope.allows(wallet.fingerprint));
    })
}

#[cfg(test)]
mod tests {
    use std::any::Any;
    use std::collections::BTreeSet;

    use sage_api::{
        AddressContactsRecord, ContactKind, GetHandles, HandleFilterMode, HandleSlotRecord,
        HandleStatus, PendingTransferStatus, SignCoinSpends, WalletInfo, WalletKind,
    };
    use serde_json::json;

    use super::*;
    use crate::{Access, CallerId, WalletScope, policy_for};

    type Filter = fn(&Caller, &mut dyn Any) -> bool;

    fn grant(op: &str) -> &'static crate::Policy {
        match policy_for(op) {
            Some(Access::Grant(p)) => p,
            _ => panic!("{op} has no grant policy"),
        }
    }

    fn filter_for(op: &str) -> Filter {
        grant(op)
            .filter
            .unwrap_or_else(|| panic!("{op} has no filter"))
    }

    fn all_with<T>(pick: impl Fn(&'static crate::Policy) -> Option<T>) -> BTreeSet<&'static str> {
        crate::operations()
            .filter(|op| matches!(policy_for(op), Some(Access::Grant(p)) if pick(p).is_some()))
            .collect()
    }

    fn caller(scope: WalletScope) -> Caller {
        Caller {
            id: CallerId::App("a".into()),
            capabilities: BTreeSet::default(),
            wallet_scope: scope,
        }
    }

    fn handles(filter: HandleFilterMode, refresh: bool) -> Value {
        serde_json::to_value(GetHandles {
            filter,
            include_unverified: false,
            refresh,
            search: None,
            offset: 0,
            limit: 10,
        })
        .unwrap()
    }

    fn spends(auto_submit: bool) -> Value {
        serde_json::to_value(SignCoinSpends {
            coin_spends: vec![],
            auto_submit,
            partial: false,
            aggregated_signature: None,
        })
        .unwrap()
    }

    #[test]
    fn get_handles_cannot_refresh_or_list_contacts() {
        let check = grant("get_handles").check.unwrap();
        assert!(check(&handles(HandleFilterMode::All, false)).is_ok());
        assert!(check(&handles(HandleFilterMode::Owned, false)).is_ok());
        assert!(check(&handles(HandleFilterMode::All, true)).is_err());
        assert!(check(&handles(HandleFilterMode::Contacts, false)).is_err());
    }

    #[test]
    fn get_handles_refuses_what_it_does_not_understand() {
        let check = grant("get_handles").check.unwrap();
        assert!(check(&json!({})).is_ok());
        for bad in [
            json!({"refresh": "true"}),
            json!({"refresh": 1}),
            json!({"refresh": null}),
            json!({"refresh": [true]}),
            json!({"filter": "bogus"}),
            json!({"filter": 5}),
            json!({"filter": null}),
            json!({"filter": ["contacts"]}),
            json!([{"refresh": true}]),
            json!("refresh"),
            json!(null),
        ] {
            assert!(check(&bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn signing_cannot_submit() {
        let check = grant("sign_coin_spends").check.unwrap();
        assert!(check(&spends(false)).is_ok());
        assert!(check(&spends(true)).is_err());
        assert!(check(&json!({})).is_ok());
        for bad in [
            json!({"auto_submit": "true"}),
            json!({"auto_submit": 1}),
            json!({"auto_submit": null}),
            json!({"auto_submit": [true]}),
            json!([{"auto_submit": true}]),
            json!("auto_submit"),
        ] {
            assert!(check(&bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn handles_are_found_anywhere_but_memos() {
        for request in [
            json!({"address": "@alice"}),
            json!({"address": " @alice"}),
            json!({"addresses": ["xch1a", "@alice"]}),
            json!({"payments": [{"address": "xch1a"}, {"address": "@alice"}]}),
            json!({"address": "xch1a", "confirmed_handles": [{"handle": "alice"}]}),
            json!({"address": "xch1a", "confirmed_handles": null}),
        ] {
            assert!(names_handle(&request), "{request}");
        }
        for request in [
            json!({"address": "xch1a", "memos": ["@alice"], "confirmed_handles": []}),
            json!({"payments": [{"address": "xch1a", "memos": ["@alice"]}]}),
            json!({"coin_ids": ["ab"], "fee": 0}),
        ] {
            assert!(!names_handle(&request), "{request}");
        }
    }

    #[test]
    fn a_theme_id_cannot_be_a_path() {
        let check = grant("get_user_theme").check.unwrap();
        for good in ["", "nft1qqqsyqcyq5rqwzqfpg9scrgwpugpzysn"] {
            assert!(check(&json!({"nft_id": good})).is_ok(), "{good}");
        }
        for bad in [
            json!({"nft_id": "/etc"}),
            json!({"nft_id": ".."}),
            json!({"nft_id": "../../x"}),
            json!({"nft_id": "nft1abc/x"}),
            json!({"nft_id": r"\\host\share"}),
            json!({"nft_id": "C:"}),
            json!({"nft_id": 5}),
            json!({}),
            json!("nft1abc"),
        ] {
            assert!(check(&bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn only_these_operations_have_checks() {
        let expected: BTreeSet<&str> = ["get_handles", "get_user_theme", "sign_coin_spends"].into();
        assert_eq!(all_with(|p| p.check), expected);
    }

    #[test]
    fn only_these_operations_have_filters() {
        let expected: BTreeSet<&str> = [
            "resolve_handle",
            "get_handle",
            "get_contacts",
            "get_contact",
            "lookup_address_contacts",
            "add_contact",
            "update_contact",
            "import_contacts",
            "get_wallets",
        ]
        .into();
        assert_eq!(all_with(|p| p.filter), expected);
    }

    fn record(status: HandleStatus) -> HandleRecord {
        serde_json::from_value(json!({
            "handle": "alice", "handle_hash": "h", "address": "xch1a", "status": status,
            "previous_address": "xch1p", "last_sent_address": "xch1s", "changed_from": "xch1c",
            "cached": true, "verification": "verified", "verification_reason": null,
            "owner_launcher_id": "", "resolved_launcher_id": "", "expiration": 0,
            "slot_coin_id": "", "slot_confirmation_height": 0, "resolved_coin_id": "",
            "resolved_confirmation_height": 0, "updated_height": 0, "verified_height": 0,
            "verified_timestamp": 0, "last_verified_at": 0
        }))
        .unwrap()
    }

    fn contact(resolution: Option<HandleRecord>) -> ContactRecord {
        ContactRecord {
            id: 1,
            name: "Alice".into(),
            note: None,
            kind: ContactKind::Handle,
            recipient: "@alice".into(),
            handle: Some("alice".into()),
            address: None,
            resolution,
            created_at: 0,
            updated_at: 0,
        }
    }

    fn assert_clean(r: &HandleRecord) {
        assert_eq!(r.previous_address, None);
        assert_eq!(r.last_sent_address, None);
        assert_eq!(r.changed_from, None);
        assert_eq!(r.status, HandleStatus::Changed);
        assert_eq!(r.address, "xch1a");
    }

    #[test]
    fn handle_history_is_removed() {
        let c = caller(WalletScope::AllWallets);
        let r = || record(HandleStatus::Changed);

        let mut resolve = ResolveHandleResponse { handle: r() };
        assert!(filter_for("resolve_handle")(&c, &mut resolve));
        assert_clean(&resolve.handle);

        let mut get = GetHandleResponse {
            handle: r(),
            slot: HandleSlotRecord {
                registry_launcher_id: String::new(),
                counter: 0,
                left_handle_hash: String::new(),
                right_handle_hash: String::new(),
                parent_id: String::new(),
                parent_parent_id: String::new(),
                parent_inner_puzzle_hash: String::new(),
                indexed_height: 0,
            },
            pending_transfer_status: PendingTransferStatus::None,
            pending_transfer: None,
        };
        assert!(filter_for("get_handle")(&c, &mut get));
        assert_clean(&get.handle);

        let mut contacts = GetContactsResponse {
            contacts: vec![contact(Some(r())), contact(None)],
            total: 2,
        };
        assert!(filter_for("get_contacts")(&c, &mut contacts));
        assert_clean(contacts.contacts[0].resolution.as_ref().unwrap());
        assert!(contacts.contacts[1].resolution.is_none());

        let mut one = GetContactResponse {
            contact: contact(Some(r())),
        };
        assert!(filter_for("get_contact")(&c, &mut one));
        assert_clean(one.contact.resolution.as_ref().unwrap());

        let mut lookup = LookupAddressContactsResponse {
            results: vec![AddressContactsRecord {
                address: "xch1a".into(),
                contacts: vec![contact(Some(r()))],
            }],
        };
        assert!(filter_for("lookup_address_contacts")(&c, &mut lookup));
        assert_clean(lookup.results[0].contacts[0].resolution.as_ref().unwrap());

        let mut add = AddContactResponse {
            contact: contact(Some(r())),
        };
        assert!(filter_for("add_contact")(&c, &mut add));
        assert_clean(add.contact.resolution.as_ref().unwrap());

        let mut update = UpdateContactResponse {
            contact: contact(Some(r())),
        };
        assert!(filter_for("update_contact")(&c, &mut update));
        assert_clean(update.contact.resolution.as_ref().unwrap());

        let mut import = ImportContactsResponse {
            added: vec![contact(None), contact(Some(r()))],
            skipped: vec![],
        };
        assert!(filter_for("import_contacts")(&c, &mut import));
        assert_clean(import.added[1].resolution.as_ref().unwrap());
    }

    #[test]
    fn wallets_out_of_scope_are_removed() {
        let wallet = |fingerprint| WalletInfo {
            name: "w".into(),
            fingerprint,
            kind: WalletKind::Bls,
            network_id: "mainnet".into(),
            emoji: None,
        };
        let mut response = GetWalletsResponse {
            wallets: vec![wallet(1), wallet(2)],
        };
        let scope = WalletScope::SelectedWallets {
            fingerprints: vec![2],
        };
        assert!(filter_for("get_wallets")(&caller(scope), &mut response));
        let left: Vec<_> = response.wallets.iter().map(|w| w.fingerprint).collect();
        assert_eq!(left, [2]);
    }

    #[test]
    fn every_filter_rejects_the_wrong_type() {
        let c = caller(WalletScope::AllWallets);
        for op in [
            "resolve_handle",
            "get_handle",
            "get_contacts",
            "get_contact",
            "lookup_address_contacts",
            "add_contact",
            "update_contact",
            "import_contacts",
            "get_wallets",
        ] {
            assert!(!filter_for(op)(&c, &mut ()), "{op}");
            // A response of another filtered type is also the wrong type.
            let mut other = GetWalletsResponse { wallets: vec![] };
            if op != "get_wallets" {
                assert!(!filter_for(op)(&c, &mut other), "{op}");
            }
        }
    }
}
