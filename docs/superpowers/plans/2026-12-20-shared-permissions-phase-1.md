# Shared Permissions Phase 1 Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Add a `sage-auth` crate that decides what any caller may do with a wallet and runs the operation under one lock, and route the RPC server through it as the owner with no visible change.

**Architecture:** A policy table has one row per operation (128 endpoints and 7 host operations). `Gate` creates a `Session` for the owner or for a `CallerSource`; each `Session` runs one operation, checking the table and calling `Sage` under the same lock. `ApprovalQueue` holds pending approvals and turns them into single-use `Approval`s that a session consumes.

**Tech Stack:** Rust 2024, tokio `RwLock`, serde_json, thiserror, async-trait, the `impl_endpoints!` macro.

**Spec:** `docs/superpowers/specs/2026-12-20-shared-permissions-design.md`. Read it before any task. Its appendix is the source for every policy row.

## Global Constraints

- Branch `shared-permissions` from `upstream/main`, in its own worktree. **Not** from `agents-mcp`: that branch has an older `sage-auth`, which phase 3 replaces. Copy the spec and this plan across; they are uncommitted on `agents-mcp`.
- **Never commit, push or amend.** Don handles git. "Checkpoint" means stop and report.
- No change an RPC client or the CLI could see: URLs, bodies, status codes, credentials, or which requests run at the same time. One accepted exception: the lock is released before the response is serialized instead of after, so a waiting request can start slightly sooner.
- `sage-auth` must not depend on `sage-apps`, `sage-rpc`, `tauri`, `rmcp` or `axum`. Don't touch `crates/sage-apps`, `src-tauri` or `src`.
- The check must never branch on `CallerId`. Only `validate_grant` and approval matching may read it.
- An operation missing from the table, or marked owner-only, is refused for every caller except the owner.
- Never hold the `Sage` lock while waiting for a user. A `CallerSource` must never take that lock.
- At most 3 pending approvals per caller; default expiry 180,000 ms.
- Prefix Cargo builds, tests and clippy with `python3 scripts/agent-run.py`. It has two slots, so run at most two at once. Run `cargo fmt` directly.
- If a build reports `stdlib.h not found`, run `export SDKROOT="$(xcrun --show-sdk-path)"`.

## Review Focus

1. **The user switches wallet while an approval waits.** The approved operation is refused, never run on the new wallet. Task 4.
2. **A grant is revoked or narrowed while a call waits for the lock or for approval.** The new grant applies. Tasks 3 and 4.
3. **A request names a wallet other than the open one.** Refused, unless the operation is `Target` and that wallet is in scope. Task 3.
4. **A new endpoint is added without a policy.** A test fails and names it; at runtime it is owner-only. Task 2.
5. **A slow RPC read is running.** Other reads still run alongside it, and exclusive requests still wait. Task 5.

## File Structure

```
crates/sage-auth/
  Cargo.toml
  src/lib.rs          module docs (how to add an endpoint), re-exports
  src/capability.rs   Capability, keys, labels, security flags
  src/caller.rs       CallerId, WalletScope, Caller, CallerSource, validate_grant
  src/policy.rs       Policy, WalletRule, ApprovalRule, the table, policy_for
  src/rules.rs        extra checks, approval condition, response filters
  src/approval.rs     ApprovalRequest, Approval, ApprovalQueue
  src/error.rs        Refusal, GateError
  src/gate.rs         Gate, Session, the check, endpoint and host operations
  src/test_utils.rs   #[cfg(test)] shared fixtures
crates/sage-rpc/src/lib.rs   handlers call the gate
Cargo.toml                   workspace dependencies
```

---

### Task 1: Capabilities and callers

**Files:**

- Create: `crates/sage-auth/Cargo.toml`, `src/lib.rs`, `src/capability.rs`, `src/caller.rs`
- Modify: `Cargo.toml` (add `sage-auth` beside the other workspace crates)

**Interfaces:**

- Produces:

```rust
pub enum Capability { WalletGetWallet, /* 49 variants */ }
impl Capability {
    pub const ALL: &'static [Capability];
    pub fn key(self) -> &'static str;
    pub fn from_key(key: &str) -> Option<Self>;      // accepts aliases
    pub fn label(self) -> &'static str;
    pub fn description(self) -> &'static str;
    pub fn reveals_secrets(self) -> bool;
    pub fn externally_observable(self) -> bool;
}
pub enum CallerId { App(String), Agent(String) }      // Ord, Hash, Clone
pub enum WalletScope { AllWallets, SelectedWallets { fingerprints: Vec<u32> } }
impl WalletScope { pub fn allows(&self, fingerprint: u32) -> bool; }  // Default: no wallets
pub struct Caller { pub id: CallerId, pub capabilities: BTreeSet<Capability>, pub wallet_scope: WalletScope }
#[async_trait] pub trait CallerSource: Send + Sync {
    async fn resolve(&self) -> Result<Caller, CallerLookupError>;
}
pub enum CallerLookupError { Revoked, Unavailable(String) }
pub enum GrantError { SecretsWithExternalAccess, NotGrantable(Capability) }
pub fn validate_grant(id: &CallerId, capabilities: &BTreeSet<Capability>) -> Result<(), GrantError>;
```

**Decisions:**

- Declare capabilities with one macro, so a key can't be listed in one place and missed in another. The variant is the key in Pascal case (`wallet.get_nfts` → `WalletGetNfts`). Serde uses the key.
- The 49: 26 reads, 14 writes, 7 host operations, `wallet.get_secret_key` and `wallet.send_xch_auto_submit`, from the appendix. Only `wallet.get_wallet` has an alias, `wallet.get_key`.
- `reveals_secrets`: only `wallet.get_secret_key`.
- `externally_observable`: `resolve_handle`, `send_xch`, `sign_coin_spends`, `create_offer`, `sign_message`, `send_transaction` (as Apps have now), and `send_assets`, `manage_coins`, `mint_assets`, `manage_assets`, `create_transaction`, `submit_transaction`, `make_offers`, `take_offers`, `cancel_offers`, and `inspect`, `edit_offers` and `edit_records`, which can make Sage send data the caller chose to a server. Nothing else, including `send_xch_auto_submit`, which Apps mark false.
- `WalletScope` serializes as Apps do: `{"kind":"allWallets"}`, `{"kind":"selectedWallets","fingerprints":[1]}`.
- Descriptions are one sentence without naming an app or agent, such as "Read the wallet's NFTs and collections."

- [ ] **Step 1: Create the worktree and crate**

Create the worktree with superpowers:using-git-worktrees. Copy the `[package]` fields and `[lints]` from `crates/sage-rpc/Cargo.toml`. Dependencies: `async-trait = "0.1.89"`, `serde` (derive), `serde_json`, `thiserror`.

- [ ] **Step 2: Write the failing tests**

In `capability.rs`:

```rust
/// Every wallet key Sage Apps stored before this crate. Never remove one.
const APPS_KEYS: &[&str] = &[
    "wallet.get_wallet", "wallet.get_key", "wallet.get_secret_key", "wallet.send_xch",
    "wallet.send_xch_auto_submit", "wallet.get_sync_status", "wallet.get_version",
    "wallet.get_xch_usd_price", "wallet.check_address", "wallet.resolve_handle",
    "wallet.get_handles", "wallet.get_contacts", "wallet.filter_unlocked_coins",
    "wallet.get_asset_coins", "wallet.get_asset_balance", "wallet.sign_coin_spends",
    "wallet.create_offer", "wallet.sign_message", "wallet.send_transaction",
    "wallet.get_public_keys", "wallet.get_derivations", "wallet.get_spendable_coin_count",
    "wallet.get_coins_by_ids", "wallet.get_coins", "wallet.get_pending_transactions",
    "wallet.get_transaction", "wallet.get_transactions",
];

#[test]
fn keys_used_by_apps_still_parse() {
    for key in APPS_KEYS {
        let parsed = Capability::from_key(key).unwrap_or_else(|| panic!("{key}"));
        assert_eq!(serde_json::from_value::<Capability>(json!(key)).unwrap(), parsed);
    }
}

#[test]
fn every_capability_is_complete_and_unique() {
    let keys: BTreeSet<_> = Capability::ALL.iter().map(|c| c.key()).collect();
    assert_eq!(keys.len(), Capability::ALL.len());
    assert_eq!(keys.len(), 49);
    for c in Capability::ALL {
        assert_eq!(Capability::from_key(c.key()), Some(*c));
        assert_eq!(serde_json::to_value(c).unwrap(), json!(c.key()));
        assert!(!c.label().is_empty() && !c.description().is_empty());
    }
}
```

In `caller.rs`:

```rust
#[test]
fn secrets_cannot_be_combined_with_external_access() {
    let app = CallerId::App("a".into());
    assert!(validate_grant(&app, &[WalletGetSecretKey, WalletGetCoins].into()).is_ok());
    assert_eq!(
        validate_grant(&app, &[WalletGetSecretKey, WalletSendXch].into()),
        Err(GrantError::SecretsWithExternalAccess)
    );
}

#[test]
fn only_apps_can_be_granted_the_secret_key() {
    assert_eq!(
        validate_grant(&CallerId::Agent("a".into()), &[WalletGetSecretKey].into()),
        Err(GrantError::NotGrantable(WalletGetSecretKey))
    );
}
```

Also `wallet_scope_uses_the_apps_format` (both JSON shapes above, each way) and `default_scope_allows_no_wallet`.

- [ ] **Step 3: Check they fail**

Run: `python3 scripts/agent-run.py cargo test -p sage-auth --lib`
Expected: compile errors for the missing types.

- [ ] **Step 4: Implement `capability.rs` and `caller.rs`** with the interfaces above.

- [ ] **Step 5: Check they pass** with the Step 3 command. Expected: 6 passed.

- [ ] **Step 6: Checkpoint**

---

### Task 2: The policy table

**Files:**

- Create: `crates/sage-auth/src/policy.rs`, `src/rules.rs`
- Modify: `crates/sage-auth/src/lib.rs`, `Cargo.toml` (add `sage-api`)

**Interfaces:**

- Consumes: `Capability`, `Caller`, `WalletScope`.
- Produces:

```rust
pub enum WalletRule { None, Active, Target, List }
pub enum ApprovalRule {
    Never,
    Always,
    Unless { waiver: Capability, condition: fn(&Value) -> bool },
}
pub enum Access { OwnerOnly, Grant(Policy) }
pub struct Policy {
    pub capability: Capability,
    pub wallet: WalletRule,
    pub approval: ApprovalRule,
    pub signs: bool,
    pub check: Option<fn(&Value) -> Result<(), &'static str>>,
    /// Returns false if the response isn't the type it expects.
    pub filter: Option<fn(&Caller, &mut dyn Any) -> bool>,
}
impl ApprovalRule { pub fn is_required(&self, caller: &Caller, request: &Value) -> bool; }
pub fn policy_for(operation: &str) -> Option<&'static Access>;
pub fn operations() -> impl Iterator<Item = &'static str>;
pub const HOST_OPERATIONS: &[&str];
```

**Decisions:**

- Operation names are the endpoint name, or for host operations: `get_public_keys`, `get_asset_balance`, `get_asset_coins`, `filter_unlocked_coins`, `make_offer_with_royalties`, `sign_message_with_public_key`, `send_transaction_immediately`.
- Fill in every row from the appendix. If the appendix looks wrong, stop and ask.
- **Checks** (in `rules.rs`): `get_handles` refuses `refresh == true` and `filter == "contacts"`. `sign_coin_spends` refuses `auto_submit == true`.
- **Condition:** `send_xch` waives approval with `WalletSendXchAutoSubmit`, unless the trimmed `address` starts with `@`. A missing or non-string address isn't waived.
- **Filters** set `previous_address`, `last_sent_address` and `changed_from` to `None` on every `HandleRecord` in `ResolveHandleResponse`, `GetHandleResponse`, `GetContactsResponse`, `GetContactResponse` and `LookupAddressContactsResponse`. `GetWalletsResponse` keeps only wallets in the caller's scope. `get_handles`, `lookup_address_handles` and `export_contacts` have no filter: the first two are what `wallet.get_handles` grants, and exported entries hold no history.

- [ ] **Step 1: Write the failing tests** in `policy.rs`

```rust
fn endpoints() -> BTreeSet<String> {
    let json = include_str!("../../sage-api/endpoints.json");
    serde_json::from_str::<BTreeMap<String, bool>>(json).unwrap().into_keys().collect()
}

#[test]
fn every_endpoint_has_a_policy() {
    let missing: Vec<_> = endpoints().into_iter().filter(|e| policy_for(e).is_none()).collect();
    assert!(missing.is_empty(), "add these to the policy table in sage-auth: {missing:?}");
}

#[test]
fn every_policy_is_for_a_real_operation() {
    let endpoints = endpoints();
    let mut seen = BTreeSet::new();
    for name in operations() {
        assert!(endpoints.contains(name) || HOST_OPERATIONS.contains(&name), "{name}");
        assert!(seen.insert(name), "{name} is listed twice");
    }
    assert_eq!(seen.len(), endpoints.len() + HOST_OPERATIONS.len());
}
```

Then these, each with the assertions listed:

- `every_capability_is_used`: every `Capability::ALL` entry is on some row, except `WalletSendXchAutoSubmit`.
- `owner_only_operations_are_exactly_these`: the owner-only set equals a literal list of the 31 names in the appendix.
- `signing_operations_need_approval`: every row with `signs` has a rule other than `Never`.
- `existing_apps_keys_cover_only_what_they_did`: for each Apps key, its operations equal a literal expected list. For example `wallet.get_contacts` → `get_contacts`, `get_contact`, `lookup_address_contacts`, `export_contacts`, and `wallet.send_xch` → `send_xch`.
- `automatic_send_never_covers_handles`: with the waiver held, approval isn't required for `{"address":"xch1abc"}`, and is for `{"address":" @alice"}` and `{}`. Without it, always required.

In `rules.rs`, build requests from the typed structs so a renamed field fails the test:

- `get_handles_cannot_refresh_or_list_contacts`: `GetHandles` with `refresh: true` and with `HandleFilterMode::Contacts` are refused; the default is allowed.
- `signing_cannot_submit`: `SignCoinSpends` with `auto_submit: true` is refused; `false` is allowed.
- `handle_history_is_removed`: for each of the five response types, the three fields become `None` and `status` is unchanged.
- `wallets_out_of_scope_are_removed`: two wallets, scope of one, one left.
- `a_filter_rejects_the_wrong_type`: returns `false` for `&mut ()`.

- [ ] **Step 2: Check they fail**

Run: `python3 scripts/agent-run.py cargo test -p sage-auth --lib`
Expected: compile errors for the missing types.

- [ ] **Step 3: Implement `policy.rs` and `rules.rs`.** Use `match` in `policy_for`, or a static slice searched by name; both are fast enough.

- [ ] **Step 4: Check they pass** with the Step 2 command. Expected: 18 passed.

- [ ] **Step 5: Checkpoint**

---

### Task 3: The gate

**Files:**

- Create: `crates/sage-auth/src/error.rs`, `src/gate.rs`, `src/test_utils.rs`
- Modify: `crates/sage-auth/src/lib.rs`, `Cargo.toml` (add `sage`, `sage-api-macro`, `tokio` with `sync`; dev: `rustls`, `tempfile`, `tokio` with `macros`, `rt-multi-thread`, `time`)

**Interfaces:**

- Consumes: everything in Tasks 1 and 2.
- Produces:

```rust
pub struct Gate { /* Arc<RwLock<Sage>> */ }           // Clone, Debug
impl Gate {
    pub fn new(sage: Arc<RwLock<Sage>>) -> Self;
    pub fn owner(&self) -> Session;
    pub fn session(&self, source: Arc<dyn CallerSource>) -> Session;
}
pub struct Session { .. }                              // runs one operation, so methods take `self`
impl Session {
    /// Checks everything that doesn't depend on the request, so a transport can refuse
    /// before parsing it.
    pub async fn precheck(&self, operation: &str) -> Result<(), GateError>;
    // For every endpoint: pub async fn send_xch(self, req: SendXch) -> Result<SendXchResponse, GateError>
    pub async fn get_public_keys(self, req: GetDerivations) -> Result<Vec<String>, GateError>;
    pub async fn get_asset_balance(self, req: GetAssetBalance) -> Result<GetAssetBalanceResponse, GateError>;
    pub async fn get_asset_coins(self, req: GetAssetCoins) -> Result<GetAssetCoinsResponse, GateError>;
    pub async fn filter_unlocked_coins(self, req: FilterUnlockedCoins) -> Result<FilterUnlockedCoinsResponse, GateError>;
    pub async fn make_offer_with_royalties(self, req: MakeOffer, expected: &MakeOfferRoyalties) -> Result<MakeOfferResponse, GateError>;
    pub async fn sign_message_with_public_key(self, req: SignMessageWithPublicKey) -> Result<SignMessageWithPublicKeyResponse, GateError>;
    pub async fn send_transaction_immediately(self, req: SendTransactionImmediately) -> Result<SendTransactionImmediatelyResponse, GateError>;
}
pub enum GateError {
    Refused(Refusal),
    NeedsApproval(Box<ApprovalRequest>),
    Wallet(sage::Error),
}
pub enum Refusal { /* below */ }
impl Refusal { pub fn code(&self) -> &'static str; }
/// In approval.rs, extended in Task 4.
pub struct ApprovalRequest {
    pub caller: CallerId,
    pub operation: &'static str,
    pub request: Value,
    pub fingerprint: Option<u32>,
    pub network: String,
}
```

| `Refusal`                                | Code                  |
| ---------------------------------------- | --------------------- |
| `PermissionDenied { operation: String }` | `permission_denied`   |
| `CallerRevoked`                          | `unauthorized`        |
| `CallerUnavailable(String)`              | `unavailable`         |
| `NoWallet`                               | `no_wallet`           |
| `WalletNotInScope`                       | `wallet_not_in_scope` |
| `WatchOnly`                              | `watch_only`          |
| `InvalidRequest(String)`                 | `invalid_request`     |
| `ApprovalInvalid`                        | `approval_invalid`    |
| `ApprovalExpired`                        | `approval_expired`    |
| `WalletChanged`                          | `wallet_changed`      |

**Decisions:**

- One private function does the whole check for grantees, and every generated and host method calls it:

```rust
async fn authorize(source: &dyn CallerSource, approval: Option<Approval>, sage: &Sage,
    operation: &'static str, request: &Value) -> Result<(Caller, &'static Policy), GateError>
```

- Order: resolve the caller, find the policy, capability, extra check, wallet rule, watch-only, approval. It runs after the lock is taken, and the same guard runs the operation.
- **Owner:** skips `authorize`, the filter and serializing the request.
- **Wallet rule:** for `Active`, a `fingerprint` in the request that differs from the open wallet is `WalletNotInScope`. For `Target`, use the request's `fingerprint`, or the open wallet's if it is absent or null. `None` and `List` need no open wallet. A fingerprint that isn't a `u32` is `InvalidRequest`.
- **`precheck`:** the owner always passes. It skips the extra check and approval, and for `Target` also the wallet rule. An unknown operation is `PermissionDenied`.
- **Filter returning `false`:** return `CallerUnavailable("unexpected response type")` rather than the unfiltered response.
- Generate endpoint methods with `impl_endpoints!`, using `read_or_write`, `maybe_await` and `endpoint_string`. Inside `repeat`, the macro rewrites any identifier containing `endpoint`, so don't name helpers that way. Shared-lock endpoints need `#[allow(unused_mut)]` on the method.
- For `make_offer_with_royalties`, the request value is `{"offer": req, "xch": expected.xch, "cats": expected.cats}`, so approval covers the royalties.
- Until Task 4, `Approval` is an empty type that can't be constructed, and required approval always returns `NeedsApproval`.

**Fixtures** (`test_utils.rs`): `two_wallets() -> (Arc<RwLock<Sage>>, u32, u32, TempDir)`, following `sage_with_two_wallets` in `src-tauri/src/agents.rs` on `agents-mcp`: testnet11, no peer discovery, logged out. Import with `save_secrets: true`, unlike the original, or signing fails for lack of a key before reaching the checks these tests rely on. Also `login(&sage, fingerprint)`, and `TestSource`, whose caller tests can change through a `Mutex<Result<Caller, CallerLookupError>>`.

- [ ] **Step 1: Write the failing tests** in `gate.rs`

Run every refusal test for both an `App` and an `Agent` with the same grant, through a helper `for_each_kind(|make_id| ...)`, and require the same code. `A` and `B` are the two wallets.

| Test                                               | Setup                                                  | Expected                                                                     |
| -------------------------------------------------- | ------------------------------------------------------ | ---------------------------------------------------------------------------- |
| `owner_can_do_everything`                          | logged out; `get_version`, `get_wallets`, then `login` | all succeed                                                                  |
| `missing_capability_is_refused`                    | holds `WalletGetVersion`; `get_coins`                  | `permission_denied`                                                          |
| `owner_only_is_refused_even_with_every_capability` | `Capability::ALL`; `logout`                            | `permission_denied`, still logged in                                         |
| `no_wallet_open`                                   | `check_address`                                        | `no_wallet`                                                                  |
| `global_operations_need_no_wallet`                 | logged out; `get_version`                              | succeeds                                                                     |
| `open_wallet_out_of_scope`                         | scope A, B open; `check_address`                       | `wallet_not_in_scope`                                                        |
| `active_operations_cannot_name_another_wallet`     | scope all, A open; `get_wallet` naming B               | `wallet_not_in_scope`                                                        |
| `target_operations_follow_the_scope`               | scope A, B open; `get_wallet_address` naming A, then B | succeeds, then `wallet_not_in_scope`                                         |
| `wallet_list_is_filtered`                          | scope A; `get_wallets`                                 | only A                                                                       |
| `signing_is_refused_for_watch_wallets`             | watch wallet open; `send_xch`                          | `watch_only`, not `NeedsApproval`                                            |
| `extra_checks_apply`                               | `get_handles` with `refresh: true`                     | `invalid_request`                                                            |
| `approval_is_requested_without_running`            | A open; `send_xch`                                     | `NeedsApproval` with caller ID, `"send_xch"`, the request, A and the network |
| `capability_is_checked_before_the_wallet`          | no grants, logged out; `get_coins`                     | `permission_denied`                                                          |
| `precheck_refuses_before_parsing`                  | no grants; `precheck("send_xch")`, `precheck("nope")`  | both `permission_denied`                                                     |
| `wallet_errors_pass_through`                       | owner, logged out; `get_coins`                         | `Wallet(sage::Error::NotLoggedIn)`                                           |
| `revoked_caller`                                   | source returns `Revoked`                               | `unauthorized`                                                               |

And the one that pins when grants are read:

```rust
#[tokio::test]
async fn grants_are_read_after_the_lock_is_taken() {
    let (sage, a, _, _dir) = two_wallets().await;
    login(&sage, a).await;
    let source = TestSource::new(caller(&[Capability::WalletGetVersion]));
    let held = sage.clone().write_owned().await;

    let call = tokio::spawn(Gate::new(sage).session(source.clone()).get_version(GetVersion {}));
    tokio::time::sleep(Duration::from_millis(100)).await;
    source.set(Err(CallerLookupError::Revoked));
    drop(held);

    assert_eq!(refusal(call.await.unwrap()).code(), "unauthorized");
}
```

- [ ] **Step 2: Check they fail**

Run: `python3 scripts/agent-run.py cargo test -p sage-auth --lib gate`
Expected: compile errors for the missing types.

- [ ] **Step 3: Implement `error.rs`, `gate.rs` and `test_utils.rs`.**

- [ ] **Step 4: Check they pass**

Run: `python3 scripts/agent-run.py cargo test -p sage-auth --lib`
Expected: all pass.

- [ ] **Step 5: Checkpoint**

---

### Task 4: Approvals

**Files:**

- Create: `crates/sage-auth/src/approval.rs` (moving `ApprovalRequest` in if Task 3 put it elsewhere)
- Modify: `crates/sage-auth/src/gate.rs`

**Interfaces:**

- Consumes: `ApprovalRequest`, `Session`, `Refusal`.
- Produces:

```rust
pub const APPROVAL_TIMEOUT_MS: u64 = 180_000;
pub const MAX_PENDING_PER_CALLER: usize = 3;

/// Permission to run one exact request once. Not `Clone`, and has no public constructor.
pub struct Approval { .. }

/// `T` is the transport's own data, such as the dialog contents and where to send the answer.
pub struct ApprovalQueue<T> { .. }                     // Default
impl<T> ApprovalQueue<T> {
    /// `request` is `None` for approvals that aren't wallet operations.
    pub fn insert(&mut self, caller: CallerId, request: Option<ApprovalRequest>, data: T,
        now_ms: u64, timeout_ms: u64) -> Result<String, TooManyPending>;
    pub fn iter(&self) -> impl Iterator<Item = &Pending<T>>;    // oldest first
    pub fn take(&mut self, id: &str) -> Option<Pending<T>>;
    pub fn take_expired(&mut self, now_ms: u64) -> Vec<Pending<T>>;
    pub fn next_expiry(&self) -> Option<u64>;
}
pub struct Pending<T> {
    pub id: String, pub caller: CallerId, pub request: Option<ApprovalRequest>,
    pub data: T, pub created_at_ms: u64, pub expires_at_ms: u64,
}
impl<T> Pending<T> {
    /// `final_request` replaces the request when the user changed it, such as the fee.
    pub fn approve(self, final_request: Option<Value>, now_ms: u64) -> Result<(Option<Approval>, T), (Refusal, T)>;
}
impl Session { pub fn with_approval(self, approval: Approval) -> Self; }
```

**Decisions:**

- IDs are UUID v4. The caller limit counts entries with and without a `request`.
- `approve` returns `T` on failure too, so the transport can still answer. It fails with `ApprovalExpired` once `now_ms >= expires_at_ms`. It gives `None` when there is no `request`.
- The gate checks an approval in this order: expired → `ApprovalExpired`; caller, operation or request differs → `ApprovalInvalid`; wallet or network differs → `WalletChanged`. Requests are compared as `Value`s, not strings.
- A session consumes its approval whatever the outcome. If the operation doesn't need one, it's ignored.
- The network is `sage.network().name`. Any change to the network or open wallet between request and approval counts.

- [ ] **Step 1: Write the failing tests**

In `approval.rs`:

- `a_caller_can_have_three_waiting`: a fourth insert fails, mixing entries with and without a `request`; another caller can still insert; after one `take`, the first can again.
- `an_approval_can_only_be_taken_once`: the second `take` of an ID is `None`.
- `expired_approvals_are_removed_together`: expiries 100, 200 and 300; `take_expired(200)` returns the first two and `next_expiry` is 300.
- `approving_too_late_fails`: `approve` at exactly `expires_at_ms` is `ApprovalExpired`, and `T` comes back.

In `gate.rs`, with a helper that requests, queues and approves. Use `sign_message_with_public_key` with a valid public key the wallet doesn't have: once allowed, it fails with `Wallet(sage::Error::InvalidKey)`, which proves it ran without needing coins.

| Test                                 | Change between request and use                               | Expected                                                 |
| ------------------------------------ | ------------------------------------------------------------ | -------------------------------------------------------- |
| `an_approved_request_runs`           | none                                                         | `Wallet(InvalidKey)`                                     |
| `another_request`                    | different message                                            | `approval_invalid`                                       |
| `another_operation`                  | used for `send_xch`                                          | `approval_invalid`                                       |
| `another_caller`                     | same grant, other ID; also same ID, `App` instead of `Agent` | `approval_invalid`                                       |
| `wallet_switched`                    | log in to B, scope all                                       | `wallet_changed`                                         |
| `network_switched`                   | `set_network_override` for A                                 | `wallet_changed`                                         |
| `expired_before_use`                 | approved at 0 with timeout 1                                 | `approval_expired`                                       |
| `grant_revoked_after_approval`       | capability removed                                           | `permission_denied`                                      |
| `the_host_can_change_the_request`    | `final_request` with another message, then use it            | `Wallet(InvalidKey)`; the original is `approval_invalid` |
| `secret_key_is_for_the_wallet_shown` | `get_secret_key` for A approved, switch to B, use for B      | `approval_invalid`                                       |

- [ ] **Step 2: Check they fail**

Run: `python3 scripts/agent-run.py cargo test -p sage-auth --lib`
Expected: compile errors for the missing types.

- [ ] **Step 3: Implement `approval.rs`** and the approval step in `authorize`. Add `uuid` (workspace, `v4`).

- [ ] **Step 4: Check they pass** with the Step 2 command.

- [ ] **Step 5: Checkpoint**

---

### Task 5: RPC through the gate

**Files:**

- Modify: `crates/sage-rpc/Cargo.toml`, `crates/sage-rpc/src/lib.rs`
- Modify: `crates/sage-auth/src/lib.rs` (module docs)

**Interfaces:**

- Consumes: `Gate::new`, `Gate::owner`, `GateError`.
- Produces: no new public API. `make_router(sage: Arc<RwLock<Sage>>) -> Router` keeps its signature.

**Decisions:**

- `AppState` holds a `Gate` instead of `sage`. The handler becomes `respond(state.gate.owner().endpoint(req).await)`.
- `respond` passes `Ok` and `GateError::Wallet` to the existing `handle`, so error responses don't change. `Refused` and `NeedsApproval` can't happen for the owner; answer them with 403 and the message so they fail closed.
- The certificate check in `cert_verifier.rs` isn't touched.

- [ ] **Step 1: Record the current behaviour**

Run on the unchanged file: `python3 scripts/agent-run.py cargo test -p sage-rpc`
Expected: all pass. Note the count.

- [ ] **Step 2: Add the test that pins full owner access**

In `crates/sage-rpc/src/tests/rpc_server.rs`, `the_owner_is_never_refused`: for every endpoint in `endpoints.json` except `get_xch_usd_price`, which calls an outside service, send `{}` to a router over a logged-out `Sage` and assert the status is never 403. Endpoints with no required fields run for real here, so use a temporary directory with peer discovery off. It passes before the change too, which is the point.

- [ ] **Step 3: Route the handler through the gate** as decided above.

- [ ] **Step 4: Check nothing changed**

Run: `python3 scripts/agent-run.py cargo test -p sage-rpc`
Expected: the Step 1 count plus one, all passing, with no edits to existing tests. `tests/locking.rs` covers reads running together and exclusive requests waiting.

- [ ] **Step 5: Document how to add an endpoint**

In the `sage-auth` module docs, in a few lines: every endpoint needs a row in `policy.rs`; use owner-only if unsure; never add an operation to an existing capability unless it returns data that capability already gives.

- [ ] **Step 6: Checkpoint**

---

### Task 6: Final checks

- [ ] **Step 1: Run the checks**

`cargo fmt` is quick. Start the other two in the same call; each takes one of the two build slots.

```sh
cargo fmt --all -- --files-with-diff --check
SQLX_OFFLINE=true python3 scripts/agent-run.py cargo clippy --workspace --all-features --all-targets -- -D warnings
python3 scripts/agent-run.py cargo test -p sage-auth -p sage-rpc -p sage-client -p sage-cli
```

Expected: no output, no warnings, all pass.

- [ ] **Step 2: Check the boundaries**

```sh
cargo tree -p sage-auth -e normal --depth 1
git status --short
```

Expected: none of `sage-apps`, `sage-rpc`, `tauri`, `rmcp` or `axum`; changes only in `Cargo.toml`, `Cargo.lock`, `crates/sage-auth`, `crates/sage-rpc` and `docs/superpowers`.

- [ ] **Step 3: Draft the PR description** and give it to Don. Say that nothing changes in the UI or for RPC clients, that the capability groups for new permissions are provisional until phase 4, and credit Hadamcik's #1019 for the policy table, caller IDs and approval binding.
