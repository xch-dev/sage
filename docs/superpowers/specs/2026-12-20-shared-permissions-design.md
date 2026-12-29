# Shared permissions for Apps, MCP and RPC

Supersedes the authorization parts of `2026-11-15-agents-shared-authorization-design.md` in #1005. The MCP
server, token format, agent store and settings UI described there still apply unless this document
says otherwise.

## Intent

Sage has three ways for something other than its own UI to use a wallet: Sage Apps, the MCP server
(PR #1005) and the RPC server. Each should be permissioned by the same rules, in one place, so that
"what may this caller do" has one answer and one implementation.

Two branches got part of the way:

- **#1005** has a shared `sage-auth` crate, but RPC is always the owner, MCP does its own check and
  dispatch, and Apps don't use it.
- **#1019** (Hadamcik's draft) has the better policy model, but Apps and agents still go through
  different rules inside it, and it predates the `RwLock` around `Sage`.

Hadamcik doesn't have time to continue #1019, so this work takes it over. It builds on `sage-auth`
and brings over #1019's policy table, caller IDs and approval binding.

## Goals

- One policy table, one check and one approval queue, used by Apps, MCP and RPC.
- The check never branches on what kind of caller is asking.
- Adding an endpoint without deciding its policy fails a test, and is owner-only at runtime.
- Nothing changes for installed apps, existing RPC clients or the CLI, except that app approvals get
  stricter in one case (see Approvals).

## Non-goals

- **WalletConnect and Sage's own UI.** Both use the Tauri commands, which stay as they are.
- **System capabilities.** The ones only Sage's built-in apps have (installing apps, resolving
  approvals and so on) stay in Apps. A built-in app that uses wallet methods, as Donation does, is an
  ordinary app caller for those.
- **Moving app installs into a shared store.** Apps keep their install records and manifests.
- **Scoped RPC tokens and pairing.** This design leaves room for them (see Phase 5) but they get
  their own design. Agent signing did too, and is now part of phase 4.

## Anti-goals

- A caller gaining access it wasn't granted because a key was renamed or widened.
- A second place that decides whether a caller may do something.
- Apps contributors having to think about agents, or the reverse.

## Approaches considered

1. **Build from `sage-auth`, taking #1019's policy model** (chosen). Merges cleanly with
   `main` and already fits the `RwLock`. Costs re-porting parts of #1019 by hand.
2. **Revive #1019 and rebase MCP onto it.** 23 conflicting files, the lock change, and its two
   check paths still to merge.
3. **Merge read-only MCP now and unify later.** Soonest to ship, but adds a second permission
   system and goes against the review feedback on #1005.

## Design

```
App webview ─┐
MCP token   ─┼─> CallerSource ─> Gate ─> Sage
RPC token   ─┤                    │
Owner cert  ─┘ (Owner)     policy table, approvals
```

### Operations and the policy table

An **operation** is one thing a caller can ask the wallet to do. Every endpoint in
`crates/sage-api/endpoints.json` is an operation of the same name. There are also a few **host
operations**: `Sage` methods that Apps use and that have no endpoint. The full list is in the
appendix.

`sage-auth` holds one table with a row per operation:

| Column          | Values                                                  |
| --------------- | ------------------------------------------------------- |
| Capability      | The capability it needs, or owner-only                  |
| Wallet rule     | `None`, `Active`, `Target` or `List`                    |
| Approval        | `Never`, `Always`, or `Unless(capability, condition)`   |
| Signs           | Whether it needs the wallet's keys                      |
| Preparable      | Whether it can be used to build an unsigned transaction |
| Response filter | Optional: removes data the capability doesn't cover     |

**Wallet rules:**

- `None`: doesn't concern a wallet (`get_version`, the XCH price). Works with no wallet logged in.
- `Active`: the logged-in wallet must be in the caller's scope. A request that names a different
  wallet is refused.
- `Target`: the request may name a wallet by fingerprint. That wallet, or the logged-in one if none
  is named, must be in scope.
- `List`: returns several wallets, filtered to those in scope.

A wallet counts as logged in only if it was loaded for the configured network. A failed network switch
can leave the previous network's wallet loaded.

**What the gate reads from a request.** `request.rs` lists every field of every request type, and either
gives it a role (the wallet it names, who it pays, whether it submits, and so on) or marks it as ignored.
Adding, renaming or removing a field doesn't compile until the list is updated, and an endpoint without an
entry doesn't compile either. Types nested in an ignored field aren't covered. The gate never looks fields up by name in JSON. It serializes a request only
to compare it with an approval.

**Extra checks and filters** today:

- `get_handles` refuses `refresh`, which needs a network lookup, and the contacts filter, which
  reveals the address book. This is the rule Apps have now.
- `sign_coin_spends` refuses `auto_submit`, so permission to sign isn't permission to broadcast. Apps
  never set it.
- `get_user_theme` refuses anything but a plain NFT ID, which becomes part of a file path.
- `resolve_handle`, `get_handle` and contact reads and writes drop a handle's previous addresses, as Apps
  do now.
- `get_wallets` is filtered by scope.

The checks are roles in `request.rs` and the filters sit in the table, so every caller gets them. Changes of shape that only suit one transport,
such as leaving row IDs out of an app's contacts, stay in that transport.

### Capabilities

`Capability` covers wallet operations only. Many operations can share one.

- Every wallet capability Apps have today keeps its key and aliases.
- An existing key never covers more data or actions than it does today. An operation may only join
  an existing key if it returns data that key already gives access to.
- A new capability covers one kind of action on one kind of asset (`wallet.send_cats`,
  `wallet.transfer_dids`), so a caller that pays in CATs can be kept from transferring DIDs. An
  operation that can touch several kinds, such as `multi_send`, has its own. The endpoints check the
  asset's kind, so `send_cat` refuses a DID's ID. Capabilities can be
  grouped for the user later with permission sets, but a stored one can't be split without
  changing what its grants mean.
- Each has a label, a description, and the two flags Apps have now: reveals secrets, and visible
  outside Sage. A grant can't combine the two.
- Only an app can hold `wallet.get_secret_key` or `wallet.send_xch_auto_submit`. The code that saves
  grants refuses them for anyone else, and the gate ignores them whatever a grant says.

Apps keep `UserBridgeCapability` as the type for manifests and stored grants, with its app-only
entries (storage, network, lifecycle, theme and so on) and its app-only flags. Each wallet entry
maps to a shared `Capability` and takes its key and security flags from it. App-only entries are
never passed to the shared layer.

### Permission sets

A **permission set** is a named list of capabilities that a user can pick instead of choosing them one
by one. The gate knows nothing about sets; it only checks the capabilities.

- **Read-only:** every read, except the secret key and the two capabilities that let the caller choose
  what is sent to an outside server (`wallet.resolve_handle` and `wallet.inspect`).
- **Prepare only:** read-only plus `wallet.prepare_transactions`.

**Full access** isn't a set. It means acting as the owner, so only RPC can offer it.

`wallet.prepare_transactions` allows an operation marked preparable while `auto_submit` is `false`,
without approval, because the result is unsigned. With `auto_submit` on, the operation's own capability and
approval are needed as usual. There is no set for signing without submitting: a signed transaction can be
submitted through any node, so signing always needs approval.

Preparing only accepts plain addresses, not handles. Sending to a handle returns its previous addresses,
takes up one of the 64 places Sage has for handles to check again before submitting, and may need the user
to confirm that the handle changed.

The appendix marks the preparable operations. Offers aren't, because they come back signed. Neither is
minting, including through `create_transaction`: it can save asset records or fetch web addresses the
caller supplies before anything is signed.

RPC offers the sets and full access as one setting for its certificate, which `sage-cli` shares. Agents use
them as a starting point for choosing permissions. Apps don't use them, because each manifest asks for the
capabilities it needs.

### Callers

A **caller** is `Owner`, or a grantee with an ID, a set of capabilities and a wallet scope. The ID
says what kind of caller it is (`App`, `Agent`, later `Service`) and which one.

Transports don't hand over a caller. They hand over a `CallerSource`, which looks one up. The gate
asks it for the caller **after** taking the lock, on every call and again after an approval, so a
revoked or edited grant applies immediately. A source must not take the `Sage` lock itself.
Nothing in a request can set the caller, its grants or an approval.

### The gate

`Gate` is the only way for a grantee to reach `Sage`. It lives in `sage-auth`, which therefore
depends on `sage` and `sage-api`. Apps don't depend on the HTTP server crate.

It has one typed method per operation, generated for endpoints with `impl_endpoints!` and written by
hand for host operations. Each method:

1. Takes the read or write lock the endpoint needs.
2. Looks up the caller. `Owner` skips to step 7.
3. Finds the operation in the table. Owner-only or missing: `permission_denied`.
4. Checks the capability, or that the call only prepares a transaction, then any extra check on the
   request.
5. Applies the wallet rule: `no_wallet` or `wallet_not_in_scope`.
6. Refuses signing operations on a watch-only wallet (`watch_only`). If approval is needed and none
   was given, returns "needs approval" without running. If one was given, checks and uses it up.
7. Runs the operation, applies the response filter for grantees, and releases the lock.

Endpoint methods refuse owner-only and unknown operations for grantees before step 1, so a call that
can never be allowed doesn't wait for the lock. A revoked caller therefore gets `permission_denied`
for those, not `unauthorized`.

Steps 2 to 7 happen under one lock, so neither the wallet nor the check can go stale before the
operation runs. The lock is never held while waiting for the user.

The gate returns a success, a refusal with a stable code, "needs approval", or the wallet's own
error unchanged. Each transport translates these into its own format. Apps keep the error codes they
return now.

If vault signing rules are added later (#1018 was closed), they belong in the gate at step 6.

### Approvals

`sage-auth` provides the queue that holds pending approvals. Each transport owns one, and the limits
are per caller, so separate queues don't weaken them. An entry has the caller ID,
operation, request, wallet, network and expiry.

- **Limits:** at most 3 waiting per caller, and they expire after 3 minutes, as Apps do now. A
  transport can ask for a shorter expiry, which Apps need for older SDKs.
- **Granting:** approving produces a single-use approval for the _final_ request. The host can only pass a
  typed change, today the fee of a `send_xch` and the confirmed address for its handle. `sage-auth`
  applies it to the request it stored, and refuses a change meant for another operation. Only the user can
  confirm a handle's address, so the gate refuses a request that comes with its own confirmations. The host then
  runs the request the approval holds. The caller can't change anything.
- **Using:** the gate checks caller, operation, exact request, wallet, network and expiry. A mismatch
  is refused, and the approval is used up either way.
- **An approval isn't a grant.** The capability and wallet scope are checked again.

The host builds what the user sees, not the caller. Reading the wallet to build a summary (token
names, royalties, resolving a handle) runs as the owner, after the caller has passed steps 3 to 6,
and goes only to the user.

**App-only approvals** (opening a URL, granting a capability or network access) use the same queue and
count towards the same limit, as they do now. They have no operation, so the gate never sees them; the
bridge acts on them.

**App approvals get stricter in one case**, because every approval is now tied to a wallet and network.
Changing network while an approval waits now refuses it. Apps get `wallet_changed`, the code they already
get when the wallet changes, so there is no new error code. The waiting
requests are cancelled and their dialogs close, because Sage reloads apps when the network changes.

Apps on `main` already refuse an approval after a wallet switch (#1107, #1110). The gate does that now.
`wallet.getSecretKey` also names the wallet the user was shown in the request itself.

Showing the dialog and delivering the answer belong to each transport. In this work only Apps do so,
with the dialogs, events and waiting behaviour they have now.

`wallet.send_xch` is the one `Unless` case: no approval if the caller also holds
`wallet.send_xch_auto_submit`, except when sending to a handle, which always asks.

### Transports

- **RPC:** the handler calls the gate as `Owner`. No change to URLs, bodies, status codes or
  credentials.
- **Apps:** the bridge still checks the webview origin, that the app is enabled for the current
  wallet, and app-only capabilities. Wallet methods then call the gate instead of `Sage`. The
  bridge's own checks of wallet capabilities, watch-only and wallet binding are removed. It doesn't
  compare wallets before running an approved call either: the gate refuses the call if the wallet or
  network changed, even if it no longer needs approval, and the bridge reports `wallet_changed`. An app
  still can't call `get_version` while the logged-in wallet is outside its scope, because of the
  "enabled" check.
- **MCP:** a token resolves to a caller, and a tool names an operation. The pre-check in `call_tool`,
  the `AgentToolExecutor` authorization and the per-capability `match` in `src-tauri` go away.
  `get_wallet` still takes no arguments. Tools that need no wallet now work without one.

`get_network` and `get_info` in Apps read the network name directly from `Sage`. They are app-only
capabilities, not wallet operations, and stay that way.

### Keeping Apps the same

Two details are easy to break when porting:

- **Effective grants:** an app also holds the required capabilities a user can't toggle, such as
  `wallet.get_xch_usd_price`. Its `CallerSource` must use the resolved grants, not the stored ones.
- **Order of errors:** a malformed request from an app without the grant returns `permission_denied`
  today, not `invalid_request`. The gate needs a way to check a caller before the request is parsed.

## Phases

Each is its own PR, stacked in order.

1. **Shared layer.** `sage-auth` with the table, capabilities, permission sets, callers, gate and
   approvals, and RPC calling the gate as owner. No visible change.
2. **RPC access setting.** The user picks full access (the default), prepare only or read-only for the RPC
   certificate. It comes before Apps because it's small and is the first real use of a limited caller.
3. **Apps.** Bridge wallet methods call the gate, and Apps use the shared approval queue. No visible change apart from the stricter approval and a few error codes in rare cases, listed in that PR.
4. **MCP (#1005).** Stacked on the others. Keeps the server, agent store, token handling and UI. The
   agent records, tokens and store move to `sage-mcp`, so `sage-auth` knows nothing about them. It
   started read-only with 12 tools. Agents now have the same wallet functions as Apps, except the
   secret key, and the user approves the same operations in a dialog in Sage's main window. A call
   that waits longer than 45 seconds returns a request id to collect the result with.
5. **Scoped RPC tokens.** Separate design. It adds `Service` callers, which can use the approval
   dialog agents have. #1019's pairing flow
   and credential screens are the starting point. One credential store should serve both kinds, and
   only one listener can default to port 9258.

#1019 can be closed with a pointer to phase 1, crediting Hadamcik.

## Testing

- **Table:** every endpoint in `endpoints.json` has a row, and every row is a real operation. Every
  capability has at least one operation, except `wallet.send_xch_auto_submit` and
  `wallet.prepare_transactions`.
- **Compatibility:** every wallet key and alias Apps have on `main` still parses, and gives access
  to the same data and actions as before.
- **Same rules for everyone:** each check runs with an `App` and an `Agent` caller holding the same
  grant, and must give the same result.
- **Gate:** each refusal; a wallet switch or revocation between request and approval; `Target` naming
  an out-of-scope wallet; response filters.
- **Approvals:** wrong caller, operation, request, wallet or network; expired; used twice; over the
  limit.
- **RPC:** existing tests pass unchanged.
- **Apps:** existing tests pass, with new ones for the stricter approval, effective grants, error
  order and the Donation app's automatic send. The sandbox
  can't run apps, so someone also checks a read, an approved send, a rejected send and an automatic
  send by hand in a dev build with test wallets.

## Left to the builder

- Module layout, type and method names, and how the table is written.
- How a `CallerSource` is expressed, as long as lookup happens under the lock.
- Wording of new capability labels and descriptions.

## Appendix: policy for every operation

Approval is `Never` unless stated. In phases 1 to 4 only the operations that Apps, the MCP tools
and RPC's permission sets use can be reached by a grantee. The rest are classified now so the table is complete, and
can be revised in phase 5.

### Reads

| Capability                             | Operations                                                                                                              | Wallet |
| -------------------------------------- | ----------------------------------------------------------------------------------------------------------------------- | ------ |
| `wallet.get_wallet`                    | `get_wallet`                                                                                                            | Active |
| `wallet.get_wallets` (new)             | `get_wallets`                                                                                                           | List   |
| `wallet.get_address` (new)             | `get_wallet_address`                                                                                                    | Target |
| `wallet.get_sync_status`               | `get_sync_status`                                                                                                       | Active |
| `wallet.get_version`                   | `get_version`                                                                                                           | None   |
| `wallet.get_xch_usd_price`             | `get_xch_usd_price`                                                                                                     | None   |
| `wallet.check_address`                 | `check_address`                                                                                                         | Active |
| `wallet.resolve_handle`                | `resolve_handle`, `get_handle`                                                                                          | Active |
| `wallet.get_handles`                   | `get_handles`, `lookup_address_handles`                                                                                 | Active |
| `wallet.get_contacts`                  | `get_contacts`, `get_contact`, `lookup_address_contacts`, `export_contacts`                                             | Active |
| `wallet.get_derivations`               | `get_derivations`                                                                                                       | Active |
| `wallet.get_spendable_coin_count`      | `get_spendable_coin_count`                                                                                              | Active |
| `wallet.get_coins_by_ids`              | `get_coins_by_ids`                                                                                                      | Active |
| `wallet.get_coins`                     | `get_coins`                                                                                                             | Active |
| `wallet.get_are_coins_spendable` (new) | `get_are_coins_spendable`                                                                                               | Active |
| `wallet.get_pending_transactions`      | `get_pending_transactions`                                                                                              | Active |
| `wallet.get_transaction`               | `get_transaction`                                                                                                       | Active |
| `wallet.get_transactions`              | `get_transactions`                                                                                                      | Active |
| `wallet.get_tokens` (new)              | `get_token`, `get_cats`, `get_all_cats`, `is_asset_owned`                                                               | Active |
| `wallet.get_nfts` (new)                | `get_nfts`, `get_nft`, `get_nft_collections`, `get_nft_collection`, `get_nft_icon`, `get_nft_thumbnail`, `get_nft_data` | Active |
| `wallet.get_dids` (new)                | `get_dids`, `get_minter_did_ids`                                                                                        | Active |
| `wallet.get_options` (new)             | `get_options`, `get_option`                                                                                             | Active |
| `wallet.get_offers` (new)              | `get_offers`, `get_offers_for_asset`, `get_offer`                                                                       | Active |
| `wallet.inspect` (new)                 | `view_offer`, `view_coin_spends`, `combine_offers`, `get_nft_metadata_updater`                                          | Active |
| `wallet.get_database_stats` (new)      | `get_database_stats`                                                                                                    | Active |
| `wallet.get_node_info` (new)           | `get_peers`, `get_networks`, `get_network`, `get_fee_rate`, `get_user_themes`, `get_user_theme`                         | None   |

`wallet.get_tokens` replaces `wallet.get_token` from #1005, which never shipped.

### Writes

All use the `Active` rule and `Always` need approval, except as noted. Every operation from
`wallet.send_xch` to `wallet.normalize_dids` is preparable, and so are the ones under `wallet.edit_nfts`,
`wallet.exercise_options`, `wallet.cancel_options` and `wallet.cancel_offers`.

| Capability                         | Operations                                                           | Signs |
| ---------------------------------- | -------------------------------------------------------------------- | ----- |
| `wallet.send_xch`                  | `send_xch` (approval `Unless`, see Approvals)                        | Yes   |
| `wallet.bulk_send_xch` (new)       | `bulk_send_xch`                                                      | Yes   |
| `wallet.send_cats` (new)           | `send_cat`, `bulk_send_cat`                                          | Yes   |
| `wallet.multi_send` (new)          | `multi_send`                                                         | Yes   |
| `wallet.transfer_nfts` (new)       | `transfer_nfts`                                                      | Yes   |
| `wallet.transfer_dids` (new)       | `transfer_dids`                                                      | Yes   |
| `wallet.transfer_options` (new)    | `transfer_options`                                                   | Yes   |
| `wallet.manage_clawbacks` (new)    | `finalize_clawback`, `claim_clawback`                                | Yes   |
| `wallet.manage_coins` (new)        | `combine`, `split`, `auto_combine_xch`, `auto_combine_cat`           | Yes   |
| `wallet.normalize_dids` (new)      | `normalize_dids`                                                     | Yes   |
| `wallet.issue_cats` (new)          | `issue_cat`                                                          | Yes   |
| `wallet.create_dids` (new)         | `create_did`                                                         | Yes   |
| `wallet.mint_nfts` (new)           | `bulk_mint_nfts`                                                     | Yes   |
| `wallet.mint_options` (new)        | `mint_option`                                                        | Yes   |
| `wallet.edit_nfts` (new)           | `add_nft_uri`, `assign_nfts_to_did`                                  | Yes   |
| `wallet.exercise_options` (new)    | `exercise_options`                                                   | Yes   |
| `wallet.cancel_options` (new)      | `cancel_options`                                                     | Yes   |
| `wallet.create_transaction` (new)  | `create_transaction`                                                 | Yes   |
| `wallet.sign_coin_spends`          | `sign_coin_spends`                                                   | Yes   |
| `wallet.submit_transaction` (new)  | `submit_transaction`                                                 | No    |
| `wallet.make_offers` (new)         | `make_offer`, `make_partial_offer`                                   | Yes   |
| `wallet.take_offers` (new)         | `take_offer`                                                         | Yes   |
| `wallet.cancel_offers` (new)       | `cancel_offer`, `cancel_offers`                                      | Yes   |
| `wallet.edit_offers` (new)         | `import_offer`, `delete_offer`                                       | No    |
| `wallet.edit_contacts` (new)       | `add_contact`, `update_contact`, `delete_contact`, `import_contacts` | No    |
| `wallet.edit_cat_records` (new)    | `resync_cat`, `update_cat`                                           | No    |
| `wallet.edit_did_records` (new)    | `update_did`                                                         | No    |
| `wallet.edit_option_records` (new) | `update_option`                                                      | No    |
| `wallet.edit_nft_records` (new)    | `update_nft`, `update_nft_collection`, `redownload_nft`              | No    |

### Host operations

`Sage` methods without an endpoint, used by Apps today. All use the `Active` rule, except
the owner-only `make_offer_royalties`, which prices the royalties that the offer dialog shows.

| Capability                     | `Sage` method                       | Approval | Signs |
| ------------------------------ | ----------------------------------- | -------- | ----- |
| `wallet.get_public_keys`       | `get_derivations`, public keys only | Never    | No    |
| `wallet.get_asset_balance`     | `get_asset_balance`                 | Never    | No    |
| `wallet.get_asset_coins`       | `get_asset_coins`                   | Never    | No    |
| `wallet.filter_unlocked_coins` | `filter_unlocked_coins`             | Never    | No    |
| `wallet.create_offer`          | `make_offer_with_royalties`         | Always   | Yes   |
| `wallet.sign_message`          | `sign_message_with_public_key`      | Always   | Yes   |
| `wallet.send_transaction`      | `send_transaction_immediately`      | Never    | No    |

`wallet.send_transaction` broadcasts a bundle that is already signed, and Apps don't ask for approval
today, so it stays `Never`. Its endpoint counterpart, `submit_transaction`, has its own key and does
ask. Phase 5 should decide whether they become one.

`wallet.send_xch_auto_submit` has no operation of its own; it only waives the approval for
`send_xch`. `wallet.prepare_transactions` (new) has none either; see Permission sets. `wallet.listen_selected_wallet_changed` is an event subscription and stays in Apps.

### Secrets

| Capability              | Operations       | Wallet | Approval |
| ----------------------- | ---------------- | ------ | -------- |
| `wallet.get_secret_key` | `get_secret_key` | Active | Always   |

### Owner-only

- **Wallets and keys:** `login`, `logout`, `generate_mnemonic`, `import_wallet`,
  `import_watch_wallet`, `add_watch_addresses`, `remove_watch_addresses`, `delete_wallet`,
  `rename_wallet`, `set_wallet_emoji`, `get_key`, `get_keys`, `add_key`, `delete_key`,
  `increase_derivation_index`, `set_change_address`
- **Database and sync:** `resync`, `delete_database`, `perform_database_maintenance`,
  `set_delta_sync`, `set_delta_sync_override`
- **Network:** `add_peer`, `remove_peer`, `set_discover_peers`, `set_mempool_discovery`,
  `set_target_peers`, `set_network`, `set_network_override`
- **Settings:** `set_transaction_expiration`, `save_user_theme`, `delete_user_theme`
- **Host operations:** `make_offer_royalties`
