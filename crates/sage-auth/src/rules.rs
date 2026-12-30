use std::any::Any;

use sage_api::{
    AddContactResponse, ContactRecord, GetContactResponse, GetContactsResponse, GetHandleResponse,
    GetWalletResponse, GetWalletsResponse, HandleRecord, ImportContactsResponse,
    LookupAddressContactsResponse, ResolveHandleResponse, UpdateContactResponse, WalletInfo,
    WalletKind,
};

use crate::Caller;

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

// A vault can use keys belonging to other wallets outside the caller's grant.
fn hide_vault_keys(wallet: &mut WalletInfo) {
    if let WalletKind::Vault { keys, .. } = &mut wallet.kind {
        keys.clear();
    }
}

/// Declares filters that change a response in place, or return false if it isn't the type given.
macro_rules! response_filters {
    ($($name:ident($response:ty) => |$caller:pat_param, $r:ident| $body:expr;)*) => {
        $(pub(crate) fn $name($caller: &Caller, response: &mut dyn Any) -> bool {
            response.downcast_mut::<$response>().map(|$r| $body).is_some()
        })*
    };
}

response_filters! {
    hide_handle_history_resolve(ResolveHandleResponse) => |_, r| hide_history(&mut r.handle);
    hide_handle_history_get(GetHandleResponse) => |_, r| hide_history(&mut r.handle);
    hide_handle_history_contacts(GetContactsResponse) => |_, r| r.contacts.iter_mut().for_each(hide_in_contact);
    hide_handle_history_contact(GetContactResponse) => |_, r| hide_in_contact(&mut r.contact);
    hide_handle_history_lookup(LookupAddressContactsResponse) => |_, r| {
        r.results.iter_mut().flat_map(|result| &mut result.contacts).for_each(hide_in_contact);
    };
    hide_handle_history_add(AddContactResponse) => |_, r| hide_in_contact(&mut r.contact);
    hide_handle_history_update(UpdateContactResponse) => |_, r| hide_in_contact(&mut r.contact);
    hide_handle_history_import(ImportContactsResponse) => |_, r| r.added.iter_mut().for_each(hide_in_contact);
    filter_wallet(GetWalletResponse) => |_, r| {
        if let Some(wallet) = &mut r.wallet {
            hide_vault_keys(wallet);
        }
    };
    filter_wallets(GetWalletsResponse) => |caller, r| {
        r.wallets.retain(|wallet| caller.wallet_scope.allows(wallet.fingerprint));
        r.wallets.iter_mut().for_each(hide_vault_keys);
    };
}

#[cfg(test)]
mod tests {
    use std::any::Any;
    use std::collections::BTreeSet;

    use sage_api::{
        AddressContactsRecord, ContactKind, HandleSlotRecord, HandleStatus, PendingTransferStatus,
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
            "get_wallet",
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
            "get_wallet",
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
