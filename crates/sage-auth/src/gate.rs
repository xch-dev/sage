use std::{
    any::Any,
    fmt,
    sync::Arc,
    time::{SystemTime, UNIX_EPOCH},
};

use sage::{MakeOfferRoyalties, Sage};
use sage_api::{
    GetDerivations, GetNetwork, GetNetworkResponse, GetNft, GetNftResponse, GetOption,
    GetOptionResponse, GetToken, GetTokenResponse, GetWallet, GetWalletResponse, MakeOffer,
    MakeOfferResponse, ResolveHandle, ResolveHandleResponse, ViewCoinSpends,
    ViewCoinSpendsResponse,
    wallet_connect::{
        FilterUnlockedCoins, FilterUnlockedCoinsResponse, GetAssetBalance, GetAssetBalanceResponse,
        GetAssetCoins, GetAssetCoinsResponse, SendTransactionImmediately,
        SendTransactionImmediatelyResponse, SignMessageWithPublicKey,
        SignMessageWithPublicKeyResponse,
    },
};
use sage_api_macro::impl_endpoints;
use sage_config::RpcAccess;
use serde::Serialize;
use tokio::sync::RwLock;

use crate::{
    Access, Approval, ApprovalRequest, Caller, CallerId, CallerSource, Capability, GateError,
    GateRequest, HandleWallet, PermissionSet, Policy, Refusal, RequestFacts, WalletRule,
    WalletScope, policy_for,
};

/// The only way for a grantee to reach the wallet.
#[derive(Debug, Clone)]
pub struct Gate {
    sage: Arc<RwLock<Sage>>,
}

impl Gate {
    pub fn new(sage: Arc<RwLock<Sage>>) -> Self {
        Self { sage }
    }

    /// A session that may do anything. Code that serves grantees gets [`Gate::lookups`] instead.
    pub(crate) fn owner(&self) -> Session {
        self.start(Subject::Owner)
    }

    /// A session that may do what the RPC access setting allows. The setting is read under the lock
    /// that the operation runs under, so a change applies to requests that are already waiting.
    pub fn rpc(&self) -> Session {
        self.start(Subject::Rpc)
    }

    /// What Sage reads for itself while serving a grantee, such as for an approval dialog.
    pub fn lookups(&self) -> Lookups {
        Lookups(self.owner())
    }

    /// A session that may do what `source`'s caller has been granted.
    pub fn session(&self, source: Arc<dyn CallerSource>) -> Session {
        self.start(Subject::Grantee(source))
    }

    fn start(&self, subject: Subject) -> Session {
        Session {
            sage: self.sage.clone(),
            subject,
            approval: None,
        }
    }
}

enum Subject {
    Owner,
    Rpc,
    Grantee(Arc<dyn CallerSource>),
}

impl Subject {
    /// Who is calling, or `None` for the owner.
    async fn resolve(&self, sage: &Sage) -> Result<Option<Caller>, Refusal> {
        match self {
            Self::Owner => Ok(None),
            Self::Rpc => Ok(rpc_caller(sage.config.rpc.access)),
            Self::Grantee(source) => Ok(Some(source.resolve().await?)),
        }
    }
}

fn rpc_caller(access: RpcAccess) -> Option<Caller> {
    let permissions = match access {
        RpcAccess::Full => return None,
        RpcAccess::PrepareOnly => PermissionSet::PrepareOnly,
        RpcAccess::ReadOnly => PermissionSet::ReadOnly,
    };
    Some(Caller {
        id: CallerId::Rpc,
        capabilities: permissions.capabilities(),
        wallet_scope: WalletScope::AllWallets,
    })
}

/// Runs one operation.
pub struct Session {
    sage: Arc<RwLock<Sage>>,
    subject: Subject,
    approval: Option<Approval>,
}

impl fmt::Debug for Session {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Session").finish_non_exhaustive()
    }
}

impl Session {
    /// The next operation must match the approval, even if it doesn't need one, and uses it up
    /// whether or not it succeeds.
    #[must_use]
    pub fn with_approval(mut self, approval: Approval) -> Self {
        self.approval = Some(approval);
        self
    }

    /// Checks everything that doesn't depend on the request, so a transport can refuse
    /// before parsing it. Passing it allows nothing: the operation checks again, and more.
    pub async fn precheck(&self, operation: &str) -> Result<(), GateError> {
        if matches!(self.subject, Subject::Owner) {
            return Ok(());
        }
        let sage = self.sage.read().await;
        let Some(caller) = self.subject.resolve(&sage).await? else {
            return Ok(());
        };
        let policy = grant_for(&caller, operation)?;
        if policy.wallet != WalletRule::Target {
            check_wallet(&caller, policy, &sage, None)?;
        }
        check_can_sign(policy, &sage)?;
        Ok(())
    }
}

/// The caller and the policy it was allowed under, or `None` for the owner.
type Allowed = Option<(Caller, &'static Policy)>;

/// Must be called with the lock that the operation will run under.
async fn allow(
    subject: &Subject,
    approval: Option<Approval>,
    sage: &Sage,
    operation: &'static str,
    request: &impl GateRequest,
) -> Result<Allowed, GateError> {
    let Some(caller) = subject.resolve(sage).await? else {
        // The owner needs none, so one here was meant for a grantee's session.
        return match approval {
            Some(_) => Err(Refusal::ApprovalInvalid.into()),
            None => Ok(None),
        };
    };
    let facts = request.facts();
    let (policy, needs_approval) = authorize(&caller, sage, operation, &facts)?;
    // Only the user can confirm a handle, so a confirmation is only good in an approved request.
    if approval.is_none() && facts.confirms_handles {
        let reason = "only the user can confirm a handle's address";
        return Err(Refusal::InvalidRequest(reason.to_string()).into());
    }
    // An approval names the wallet the user saw, so it's checked even if none is needed any more.
    if needs_approval || approval.is_some() {
        let current = ApprovalRequest {
            handle_wallet: if operation == "send_xch" && facts.uses_handles() {
                Some(HandleWallet(Arc::downgrade(
                    &sage.wallet().map_err(|_| Refusal::NoWallet)?,
                )))
            } else {
                None
            },
            caller: caller.id.clone(),
            operation,
            request: serde_json::to_value(request)
                .map_err(|error| Refusal::InvalidRequest(error.to_string()))?,
            fingerprint: open_wallet(sage).ok(),
            network: sage.network().name.clone(),
        };
        match approval {
            Some(approval) => approval.check(&current, unix_time_ms())?,
            None => {
                // Don't ask for a signature this wallet cannot give. The operation
                // checks again under its own lock after the user approves.
                if policy.signs {
                    sage.check_wallet_support(operation).await?;
                }
                return Err(GateError::NeedsApproval(Box::new(current)));
            }
        }
    }
    Ok(Some((caller, policy)))
}

/// Everything but the approval, and whether one is needed.
fn authorize(
    caller: &Caller,
    sage: &Sage,
    operation: &str,
    request: &RequestFacts<'_>,
) -> Result<(&'static Policy, bool), Refusal> {
    let policy = grant_for(caller, operation)?;
    let prepares = policy.prepares(caller, request);
    if !prepares && !caller.holds(policy.capability) {
        return Err(permission_denied(operation));
    }
    if let Some(reason) = request.refused {
        return Err(Refusal::InvalidRequest(reason.to_string()));
    }
    check_wallet(caller, policy, sage, request.fingerprint)?;
    check_can_sign(policy, sage)?;
    Ok((
        policy,
        !prepares && policy.approval.is_required(caller, request),
    ))
}

/// A clock before 1970 counts as the far future, so approvals expire.
fn unix_time_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(u64::MAX, |elapsed| elapsed.as_millis() as u64)
}

/// Refuses what no grantee may do before waiting for the lock. Many of these operations take the
/// write lock, and waiting for it holds up everyone else. RPC's access may change while it waits,
/// so [`allow`] decides again.
async fn refuse_owner_only(
    sage: &RwLock<Sage>,
    subject: &Subject,
    operation: &str,
) -> Result<(), Refusal> {
    if matches!(policy_for(operation), Some(Access::Grant(_))) {
        return Ok(());
    }
    let limited = match subject {
        Subject::Owner => false,
        Subject::Rpc => rpc_caller(sage.read().await.config.rpc.access).is_some(),
        Subject::Grantee(_) => true,
    };
    if limited {
        return Err(permission_denied(operation));
    }
    Ok(())
}

fn permission_denied(operation: &str) -> Refusal {
    Refusal::PermissionDenied {
        operation: operation.to_string(),
    }
}

/// The operation's policy, if the caller holds a capability that can allow it. Preparing a
/// transaction also depends on the request, which [`authorize`] checks.
fn grant_for(caller: &Caller, operation: &str) -> Result<&'static Policy, Refusal> {
    if operation == "make_app_partial_offer" && !matches!(caller.id, CallerId::App(_)) {
        return Err(permission_denied(operation));
    }
    match policy_for(operation) {
        Some(Access::Grant(policy))
            if caller.holds(policy.capability)
                || (policy.preparable && caller.holds(Capability::WalletPrepareTransactions)) =>
        {
            Ok(policy)
        }
        _ => Err(permission_denied(operation)),
    }
}

/// A failed network switch can leave a wallet loaded for the previous network, which doesn't count.
fn open_wallet(sage: &Sage) -> Result<u32, Refusal> {
    sage.wallet()
        .ok()
        .filter(|wallet| wallet.genesis_challenge == sage.network().genesis_challenge)
        .map(|wallet| wallet.fingerprint)
        .ok_or(Refusal::NoWallet)
}

fn check_wallet(
    caller: &Caller,
    policy: &Policy,
    sage: &Sage,
    named: Option<u32>,
) -> Result<(), Refusal> {
    let fingerprint = match policy.wallet {
        WalletRule::None | WalletRule::List => return Ok(()),
        WalletRule::Active => {
            let open = open_wallet(sage)?;
            if named.is_some_and(|named| named != open) {
                return Err(Refusal::WalletNotInScope);
            }
            open
        }
        WalletRule::Target => match named {
            Some(named) => named,
            None => open_wallet(sage)?,
        },
    };
    if caller.wallet_scope.allows(fingerprint) {
        Ok(())
    } else {
        Err(Refusal::WalletNotInScope)
    }
}

fn check_can_sign(policy: &Policy, sage: &Sage) -> Result<(), Refusal> {
    if policy.signs && sage.is_watch_only() {
        return Err(Refusal::WatchOnly);
    }
    Ok(())
}

/// Applies the response filter, unless the owner is asking.
fn finish<T: Any>(allowed: Allowed, mut response: T) -> Result<T, GateError> {
    if let Some((caller, policy)) = allowed
        && let Some(filter) = policy.filter
        && !filter(&caller, &mut response)
    {
        return Err(Refusal::CallerUnavailable("unexpected response type".to_string()).into());
    }
    Ok(response)
}

impl_endpoints! {
    impl Session {
        (repeat
            #[allow(unused_mut)]
            pub async fn endpoint(self, req: sage_api::Endpoint) -> Result<sage_api::EndpointResponse, GateError> {
                refuse_owner_only(&self.sage, &self.subject, endpoint_string).await?;
                let mut sage = self.sage.read_or_write().await;
                let allowed = allow(&self.subject, self.approval, &sage, endpoint_string, &req).await?;
                sage.check_wallet_support(endpoint_string).await?;
                let response = sage.endpoint(req) maybe_await?;
                finish(allowed, response)
            }
        )
    }
}

/// Host operations that are a `Sage` method of the same name.
macro_rules! host_operations {
    ($($name:ident($req:ty) -> $res:ty;)*) => {
        impl Session {
            $(pub async fn $name(self, req: $req) -> Result<$res, GateError> {
                let sage = self.sage.read().await;
                let allowed =
                    allow(&self.subject, self.approval, &sage, stringify!($name), &req).await?;
                sage.check_wallet_support(stringify!($name)).await?;
                let response = sage.$name(req).await?;
                finish(allowed, response)
            })*
        }
    };
}

impl GateRequest for Vec<[u8; 32]> {
    fn facts(&self) -> RequestFacts<'_> {
        RequestFacts::default()
    }
}

host_operations! {
    get_token_names(Vec<[u8; 32]>) -> Vec<(Option<String>, Option<String>)>;
    make_offer_royalties(MakeOffer) -> MakeOfferRoyalties;
    get_asset_balance(GetAssetBalance) -> GetAssetBalanceResponse;
    get_asset_coins(GetAssetCoins) -> GetAssetCoinsResponse;
    filter_unlocked_coins(FilterUnlockedCoins) -> FilterUnlockedCoinsResponse;
    sign_message_with_public_key(SignMessageWithPublicKey) -> SignMessageWithPublicKeyResponse;
    send_transaction_immediately(SendTransactionImmediately) -> SendTransactionImmediatelyResponse;
}

/// The only operations that code serving a grantee may run without the grantee's permissions. None
/// of them signs, sends or returns secrets, and the answers are for the user, not the grantee.
#[derive(Debug)]
pub struct Lookups(Session);

macro_rules! lookups {
    ($($name:ident($req:ty) -> $res:ty;)*) => {
        impl Lookups {
            $(pub async fn $name(self, req: $req) -> Result<$res, GateError> {
                self.0.$name(req).await
            })*
        }
    };
}

lookups! {
    get_wallet(GetWallet) -> GetWalletResponse;
    get_network(GetNetwork) -> GetNetworkResponse;
    get_token(GetToken) -> GetTokenResponse;
    get_nft(GetNft) -> GetNftResponse;
    get_option(GetOption) -> GetOptionResponse;
    make_offer_royalties(MakeOffer) -> MakeOfferRoyalties;
    view_coin_spends(ViewCoinSpends) -> ViewCoinSpendsResponse;
}

impl ApprovalRequest {
    fn check_wallet(&self, sage: &Sage) -> Result<(), Refusal> {
        if self.network != sage.network().name || self.fingerprint != open_wallet(sage).ok() {
            return Err(Refusal::WalletChanged);
        }
        if let Some(expected) = &self.handle_wallet {
            let current = sage.wallet().map_err(|_| Refusal::WalletChanged)?;
            if !expected.0.ptr_eq(&Arc::downgrade(&current)) {
                return Err(Refusal::WalletChanged);
            }
        }
        Ok(())
    }
}

impl Lookups {
    pub async fn check_approval_wallet(self, needed: &ApprovalRequest) -> Result<(), Refusal> {
        let sage = self.0.sage.read().await;
        needed.check_wallet(&sage)
    }

    /// Only the handle preview releases the guard. The approved send still
    /// runs through Session under the gate's usual permission and wallet checks.
    pub async fn resolve_handle(
        self,
        needed: &ApprovalRequest,
        request: ResolveHandle,
    ) -> Result<ResolveHandleResponse, GateError> {
        let lookup = {
            let sage = self.0.sage.read().await;
            needed.check_wallet(&sage)?;
            if needed.handle_wallet.is_none() {
                return Err(Refusal::ApprovalInvalid.into());
            }
            sage.prepare_handle_lookup(request)
        };
        let selected = lookup.await;
        // Peer state is reset in place. Never query a replacement network's peer.
        needed.check_wallet(&*self.0.sage.read().await)?;
        let outcome = selected?.verify().await;
        // Even a rejected reply can change the cache. Apply it under the guard.
        let sage = self.0.sage.read().await;
        needed.check_wallet(&sage)?;
        Ok(outcome.resolve().await?)
    }

    /// Resolve the vault defaults before the gate binds approval to a specific offer.
    pub async fn offer_defaults(
        self,
        expires: Option<u64>,
    ) -> Result<(Option<u64>, bool), GateError> {
        let sage = self.0.sage.read().await;
        Ok((
            sage.offer_expiration(expires, false)?,
            sage.reserves_offer_coins(None).await?,
        ))
    }
}

/// A weak reference distinguishes closing and reopening the same wallet
/// without keeping it alive while an approval waits.
#[derive(Debug, Clone)]
pub struct PartialOfferWallet(std::sync::Weak<sage_wallet::Wallet>);

impl Lookups {
    pub async fn partial_offer_wallet(self) -> Result<PartialOfferWallet, GateError> {
        let sage = self.0.sage.read().await;
        Ok(PartialOfferWallet(Arc::downgrade(&sage.wallet()?)))
    }
}

impl Session {
    pub async fn make_app_partial_offer(
        self,
        request: sage_api::MakePartialOffer,
        wallet: &PartialOfferWallet,
        revocable: bool,
    ) -> Result<sage_api::MakePartialOfferResponse, GateError> {
        let sage = self.sage.read().await;
        let current = sage.wallet().map_err(|_| Refusal::WalletChanged)?;
        if !wallet.0.ptr_eq(&Arc::downgrade(&current)) {
            return Err(Refusal::WalletChanged.into());
        }
        let allowed = allow(
            &self.subject,
            self.approval,
            &sage,
            "make_app_partial_offer",
            &request,
        )
        .await?;
        if revocable {
            return Err(sage::Error::RevocableAppPayment.into());
        }
        sage.check_wallet_support("make_app_partial_offer").await?;
        let response = sage.make_app_partial_offer(request).await?;
        finish(allowed, response)
    }
}

/// What `make_offer_with_royalties` is checked and approved as.
#[derive(Serialize)]
struct OfferWithRoyalties<'a, C> {
    offer: &'a MakeOffer,
    xch: u64,
    cats: &'a C,
}

impl<C: Serialize> GateRequest for OfferWithRoyalties<'_, C> {
    fn facts(&self) -> RequestFacts<'_> {
        let Self {
            offer,
            xch: _,
            cats: _,
        } = self;
        offer.facts()
    }
}

impl Session {
    /// The network in use. Any known caller may ask, unlike the `get_network` operation, whose
    /// capability also covers the user's peers and network list.
    pub async fn current_network(self) -> Result<GetNetworkResponse, GateError> {
        let sage = self.sage.read().await;
        self.subject.resolve(&sage).await?;
        Ok(sage.get_network(GetNetwork {})?)
    }

    pub async fn get_public_keys(self, req: GetDerivations) -> Result<Vec<String>, GateError> {
        let sage = self.sage.read().await;
        let allowed = allow(&self.subject, self.approval, &sage, "get_public_keys", &req).await?;
        sage.check_wallet_support("get_public_keys").await?;
        let response = sage.get_derivations(req).await?;
        let public_keys = response
            .derivations
            .into_iter()
            .filter_map(|d| d.public_key);
        finish(allowed, public_keys.collect())
    }

    pub async fn make_offer_with_royalties(
        self,
        req: MakeOffer,
        expected: &MakeOfferRoyalties,
    ) -> Result<MakeOfferResponse, GateError> {
        let sage = self.sage.read().await;
        let request = OfferWithRoyalties {
            offer: &req,
            xch: expected.xch,
            cats: &expected.cats,
        };
        let operation = "make_offer_with_royalties";
        let allowed = allow(&self.subject, self.approval, &sage, operation, &request).await?;
        sage.check_wallet_support(operation).await?;
        let response = sage.make_offer_with_royalties(req, expected).await?;
        finish(allowed, response)
    }
}

#[cfg(test)]
mod tests {
    mod handle_approval;
    use std::time::Duration;

    use sage_api::{
        Amount, CheckAddress, GetCoins, GetHandles, GetSecretKey, GetVersion, GetWallet,
        GetWalletAddress, GetWallets, HandleConfirmation, Login, Logout, SendXch, SetNetwork,
        SetNetworkOverride, TransactionResponse, TransferNfts,
    };
    use serde::{Serializer, de::DeserializeOwned, ser::Error as _};
    use serde_json::{Value, json};

    use super::*;
    use crate::{
        APPROVAL_TIMEOUT_MS, ApprovalChange, ApprovalQueue, CallerLookupError, Pendable,
        TestSource, caller, login, login_watch_wallet, operations, send_xch, two_wallets,
    };

    type MakeId = fn(String) -> CallerId;

    /// Runs a test for an app and an agent, which must get the same results.
    async fn for_each_kind(run: impl AsyncFn(MakeId)) {
        for make_id in [CallerId::App as MakeId, CallerId::Agent] {
            run(make_id).await;
        }
    }

    fn grantee(make_id: MakeId, capabilities: &[Capability]) -> Caller {
        Caller {
            id: make_id("a".to_string()),
            ..caller(capabilities)
        }
    }

    fn only(fingerprint: u32) -> WalletScope {
        WalletScope::SelectedWallets {
            fingerprints: vec![fingerprint],
        }
    }

    fn session(sage: &Arc<RwLock<Sage>>, caller: Caller) -> Session {
        Gate::new(sage.clone()).session(TestSource::new(caller))
    }

    fn refusal<T>(result: Result<T, GateError>) -> Refusal {
        match result {
            Err(GateError::Refused(refusal)) => refusal,
            Err(error) => panic!("expected a refusal, got {error:?}"),
            Ok(_) => panic!("expected a refusal, but it ran"),
        }
    }

    fn approval_request<T>(result: Result<T, GateError>) -> ApprovalRequest {
        match result {
            Err(GateError::NeedsApproval(request)) => *request,
            Err(error) => panic!("expected an approval request, got {error:?}"),
            Ok(_) => panic!("expected an approval request, but it ran"),
        }
    }

    fn parse<T: DeserializeOwned>(value: Value) -> T {
        serde_json::from_value(value).unwrap()
    }

    fn get_coins() -> GetCoins {
        parse(json!({"offset": 0, "limit": 10}))
    }

    fn check_address() -> CheckAddress {
        CheckAddress {
            address: "txch1abc".to_string(),
        }
    }

    fn wallet_address(fingerprint: u32) -> GetWalletAddress {
        GetWalletAddress {
            fingerprint,
            network_id: "testnet11".to_string(),
        }
    }

    fn make_offer() -> MakeOffer {
        parse(json!({"requested_assets": [], "offered_assets": [], "fee": 0}))
    }

    fn derivations() -> GetDerivations {
        parse(json!({"offset": 0, "limit": 10}))
    }

    /// Signing with a key no wallet has fails with `InvalidKey`, which shows that it ran.
    fn sign_message(message: &str) -> SignMessageWithPublicKey {
        SignMessageWithPublicKey {
            message: message.to_string(),
            public_key: "97f1d3a73197d7942695638c4fa9ac0fc3688c4f9774b905a14e3a3f171bac58\
                         6c55e83ff97a1aeffb3af00adb22c6bb"
                .to_string(),
        }
    }

    fn assert_signing_ran<T>(result: Result<T, GateError>) {
        match result {
            Err(GateError::Wallet(sage::Error::InvalidKey)) => {}
            Err(error) => panic!("expected an invalid key, got {error:?}"),
            Ok(_) => panic!("expected an invalid key, but it succeeded"),
        }
    }

    /// Queues and approves a request, as a transport would.
    fn approve(request: ApprovalRequest, change: Option<ApprovalChange>) -> Approval {
        let now_ms = unix_time_ms();
        let mut queue = ApprovalQueue::default();
        let id = queue
            .insert(
                Pendable::Operation(request),
                (),
                now_ms,
                APPROVAL_TIMEOUT_MS,
            )
            .unwrap();
        let pending = queue.take(&id).unwrap();
        pending.approve(change, now_ms).unwrap().0.unwrap()
    }

    async fn request_signing(sage: &Arc<RwLock<Sage>>, caller: Caller) -> ApprovalRequest {
        let session = session(sage, caller);
        approval_request(
            session
                .sign_message_with_public_key(sign_message("a"))
                .await,
        )
    }

    async fn approved_signing(sage: &Arc<RwLock<Sage>>, caller: Caller) -> Approval {
        approve(request_signing(sage, caller).await, None)
    }

    #[tokio::test]
    async fn owner_can_do_everything() {
        let (sage, a, _, _dir) = two_wallets().await;
        let gate = Gate::new(sage.clone());
        gate.owner().get_version(GetVersion {}).await.unwrap();
        let wallets = gate.owner().get_wallets(GetWallets {}).await.unwrap();
        assert_eq!(wallets.wallets.len(), 2);
        gate.owner().login(Login { fingerprint: a }).await.unwrap();
        assert_eq!(sage.read().await.wallet().unwrap().fingerprint, a);
    }

    #[tokio::test]
    async fn rpc_follows_its_access_setting() {
        let (sage, a, _, _dir) = two_wallets().await;
        login(&sage, a).await;
        let gate = Gate::new(sage.clone());
        for (access, prepares) in [(RpcAccess::ReadOnly, false), (RpcAccess::PrepareOnly, true)] {
            sage.write().await.set_rpc_access(access).unwrap();
            gate.rpc().get_coins(get_coins()).await.unwrap();
            let result = gate.rpc().send_xch(send_xch()).await;
            if prepares {
                assert!(matches!(result, Err(GateError::Wallet(_))), "{result:?}");
            } else {
                assert_eq!(refusal(result).code(), "permission_denied");
            }
            for operation in ["logout", "get_secret_key", "sign_coin_spends", "nope"] {
                let result = gate.rpc().precheck(operation).await;
                assert_eq!(refusal(result).code(), "permission_denied", "{operation}");
            }
            assert_eq!(
                refusal(gate.rpc().logout(Logout {}).await).code(),
                "permission_denied"
            );
        }

        let access = RpcAccess::Full;
        sage.write().await.set_rpc_access(access).unwrap();
        gate.rpc().precheck("logout").await.unwrap();
        gate.rpc().logout(Logout {}).await.unwrap();
        assert!(sage.read().await.wallet().is_err());
    }

    #[tokio::test]
    async fn rpc_access_is_read_after_the_lock_is_taken() {
        let (sage, a, _, _dir) = two_wallets().await;
        login(&sage, a).await;
        let mut held = sage.clone().write_owned().await;

        let session = Gate::new(sage.clone()).rpc();
        let call = tokio::spawn(session.logout(Logout {}));
        // Has no early check, so only the one made under the lock can refuse it.
        let send = tokio::spawn(Gate::new(sage.clone()).rpc().send_xch(send_xch()));
        tokio::time::sleep(Duration::from_millis(100)).await;
        held.set_rpc_access(RpcAccess::ReadOnly).unwrap();
        drop(held);

        assert_eq!(refusal(call.await.unwrap()).code(), "permission_denied");
        assert_eq!(refusal(send.await.unwrap()).code(), "permission_denied");
        assert!(sage.read().await.wallet().is_ok());
    }

    #[tokio::test]
    async fn limited_rpc_is_refused_under_the_lock_too() {
        let (sage, a, _, _dir) = two_wallets().await;
        login(&sage, a).await;
        let mut sage = sage.write().await;
        sage.set_rpc_access(RpcAccess::ReadOnly).unwrap();
        let result = allow(&Subject::Rpc, None, &sage, "logout", &Logout {}).await;
        assert_eq!(refusal(result).code(), "permission_denied");
    }

    #[tokio::test]
    async fn limited_rpc_is_refused_without_waiting_for_the_lock() {
        let (sage, _, _, _dir) = two_wallets().await;
        for access in [RpcAccess::ReadOnly, RpcAccess::PrepareOnly] {
            sage.write().await.set_rpc_access(access).unwrap();
            let _held = sage.read().await;
            let logout = Gate::new(sage.clone()).rpc().logout(Logout {});
            let result = tokio::time::timeout(Duration::from_secs(5), logout)
                .await
                .expect("it waited for the lock");
            assert_eq!(refusal(result).code(), "permission_denied");
        }
    }

    #[tokio::test]
    async fn missing_capability_is_refused() {
        let (sage, a, _, _dir) = two_wallets().await;
        login(&sage, a).await;
        for_each_kind(async |make_id| {
            let session = session(&sage, grantee(make_id, &[Capability::WalletGetVersion]));
            assert_eq!(
                refusal(session.get_coins(get_coins()).await).code(),
                "permission_denied"
            );
        })
        .await;
    }

    #[tokio::test]
    async fn owner_only_is_refused_even_with_every_capability() {
        let (sage, a, _, _dir) = two_wallets().await;
        login(&sage, a).await;
        for_each_kind(async |make_id| {
            let session = session(&sage, grantee(make_id, Capability::ALL));
            assert_eq!(
                refusal(session.logout(Logout {}).await).code(),
                "permission_denied"
            );
            assert_eq!(sage.read().await.wallet().unwrap().fingerprint, a);
        })
        .await;
    }

    #[tokio::test]
    async fn owner_only_is_refused_without_waiting_for_the_lock() {
        let (sage, _, _, _dir) = two_wallets().await;
        let _held = sage.read().await;
        let session = session(&sage, caller(Capability::ALL));
        let result = tokio::time::timeout(Duration::from_secs(5), session.logout(Logout {}))
            .await
            .expect("it waited for the lock");
        assert_eq!(refusal(result).code(), "permission_denied");
    }

    #[tokio::test]
    async fn no_wallet_open() {
        let (sage, _, _, _dir) = two_wallets().await;
        for_each_kind(async |make_id| {
            let session = session(&sage, grantee(make_id, &[Capability::WalletCheckAddress]));
            assert_eq!(
                refusal(session.check_address(check_address()).await).code(),
                "no_wallet"
            );
        })
        .await;
    }

    /// Fails to switch from testnet11 to mainnet, which leaves the testnet11 wallet loaded.
    async fn fail_to_switch_network(sage: &RwLock<Sage>, fingerprint: u32) {
        let mut sage = sage.write().await;
        sage.config.network.default_network = "mainnet".to_string();
        let path = sage.wallet_db_path(fingerprint).unwrap();
        sage.config.network.default_network = "testnet11".to_string();
        std::fs::create_dir_all(path).unwrap();
        let name = "mainnet".to_string();
        sage.set_network(SetNetwork { name }).await.unwrap_err();
        assert_eq!(sage.wallet().unwrap().fingerprint, fingerprint);
        assert_eq!(sage.network().name, "mainnet");
    }

    #[tokio::test]
    async fn a_wallet_left_on_another_network_cannot_be_used() {
        let (sage, a, _, _dir) = two_wallets().await;
        login(&sage, a).await;
        let approval = approved_signing(&sage, caller(&[Capability::WalletSignMessage])).await;
        fail_to_switch_network(&sage, a).await;

        for_each_kind(async |make_id| {
            let caller = grantee(make_id, Capability::ALL);
            let read = session(&sage, caller.clone())
                .check_address(check_address())
                .await;
            assert_eq!(refusal(read).code(), "no_wallet");
            let signing = session(&sage, caller.clone())
                .sign_message_with_public_key(sign_message("a"))
                .await;
            assert_eq!(refusal(signing).code(), "no_wallet");
            let precheck = session(&sage, caller).precheck("send_xch").await;
            assert_eq!(refusal(precheck).code(), "no_wallet");
        })
        .await;

        let signing = session(&sage, caller(&[Capability::WalletSignMessage]))
            .with_approval(approval)
            .sign_message_with_public_key(sign_message("a"))
            .await;
        assert_eq!(refusal(signing).code(), "no_wallet");
    }

    #[tokio::test]
    async fn global_operations_need_no_wallet() {
        let (sage, _, _, _dir) = two_wallets().await;
        for_each_kind(async |make_id| {
            let mut caller = grantee(make_id, &[Capability::WalletGetVersion]);
            caller.wallet_scope = WalletScope::default();
            let session = session(&sage, caller);
            session.get_version(GetVersion {}).await.unwrap();
        })
        .await;
    }

    #[tokio::test]
    async fn open_wallet_out_of_scope() {
        let (sage, a, b, _dir) = two_wallets().await;
        login(&sage, b).await;
        for_each_kind(async |make_id| {
            let mut caller = grantee(make_id, &[Capability::WalletCheckAddress]);
            caller.wallet_scope = only(a);
            let session = session(&sage, caller);
            assert_eq!(
                refusal(session.check_address(check_address()).await).code(),
                "wallet_not_in_scope"
            );
        })
        .await;
    }

    #[tokio::test]
    async fn active_operations_cannot_name_another_wallet() {
        let (sage, a, b, _dir) = two_wallets().await;
        login(&sage, a).await;
        for_each_kind(async |make_id| {
            let caller = grantee(make_id, &[Capability::WalletGetWallet]);
            for fingerprint in [None, Some(a)] {
                let response = session(&sage, caller.clone())
                    .get_wallet(GetWallet { fingerprint })
                    .await
                    .unwrap();
                assert_eq!(response.wallet.unwrap().fingerprint, a);
            }
            let named = session(&sage, caller)
                .get_wallet(GetWallet {
                    fingerprint: Some(b),
                })
                .await;
            assert_eq!(refusal(named).code(), "wallet_not_in_scope");
        })
        .await;
        let secret = session(&sage, caller(&[Capability::WalletGetSecretKey]))
            .get_secret_key(GetSecretKey { fingerprint: b })
            .await;
        assert_eq!(refusal(secret).code(), "wallet_not_in_scope");
    }

    #[tokio::test]
    async fn target_operations_follow_the_scope() {
        let (sage, a, b, _dir) = two_wallets().await;
        login(&sage, b).await;
        for_each_kind(async |make_id| {
            let mut caller = grantee(make_id, &[Capability::WalletGetAddress]);
            caller.wallet_scope = only(a);
            session(&sage, caller.clone())
                .get_wallet_address(wallet_address(a))
                .await
                .unwrap();
            let other = session(&sage, caller)
                .get_wallet_address(wallet_address(b))
                .await;
            assert_eq!(refusal(other).code(), "wallet_not_in_scope");
        })
        .await;
    }

    #[tokio::test]
    async fn target_operations_default_to_the_open_wallet() {
        let (sage, a, b, _dir) = two_wallets().await;
        let policy = grant_for(&caller(Capability::ALL), "get_wallet_address").unwrap();
        let mut caller = caller(&[Capability::WalletGetAddress]);
        caller.wallet_scope = only(a);

        let result = check_wallet(&caller, policy, &*sage.read().await, None);
        assert_eq!(result, Err(Refusal::NoWallet));
        login(&sage, a).await;
        let result = check_wallet(&caller, policy, &*sage.read().await, None);
        assert_eq!(result, Ok(()));
        login(&sage, b).await;
        let result = check_wallet(&caller, policy, &*sage.read().await, None);
        assert_eq!(result, Err(Refusal::WalletNotInScope));
    }

    #[tokio::test]
    async fn wallet_list_is_filtered() {
        let (sage, a, _, _dir) = two_wallets().await;
        for_each_kind(async |make_id| {
            let mut caller = grantee(make_id, &[Capability::WalletGetWallets]);
            caller.wallet_scope = only(a);
            let response = session(&sage, caller)
                .get_wallets(GetWallets {})
                .await
                .unwrap();
            let left: Vec<_> = response.wallets.iter().map(|w| w.fingerprint).collect();
            assert_eq!(left, [a]);
        })
        .await;
    }

    #[tokio::test]
    async fn only_the_owner_sees_vault_key_fingerprints() {
        use sage_api::{GetWalletsResponse, WalletInfo, WalletKind};

        let kind = |keys| WalletKind::Vault {
            vault_id: "vault1".into(),
            launcher_id: "01".into(),
            keys,
        };
        let vault = WalletInfo {
            name: "Savings".into(),
            fingerprint: 1,
            kind: kind(vec![2]),
            network_id: "mainnet".into(),
            emoji: None,
        };
        let single = || GetWalletResponse {
            wallet: Some(vault.clone()),
        };
        let list = || GetWalletsResponse {
            wallets: vec![vault.clone()],
        };
        assert_eq!(
            finish(None, single()).unwrap().wallet.unwrap().kind,
            vault.kind
        );
        assert_eq!(finish(None, list()).unwrap().wallets[0].kind, vault.kind);
        for_each_kind(async |make_id| {
            let mut caller = grantee(
                make_id,
                &[Capability::WalletGetWallet, Capability::WalletGetWallets],
            );
            caller.wallet_scope = only(1);
            let allowed = |op| Some((caller.clone(), grant_for(&caller, op).unwrap()));
            let wallet = finish(allowed("get_wallet"), single())
                .unwrap()
                .wallet
                .unwrap();
            assert_eq!(wallet.kind, kind(vec![]));
            let wallets = finish(allowed("get_wallets"), list()).unwrap().wallets;
            assert_eq!(wallets[0].kind, kind(vec![]));
        })
        .await;
    }

    #[test]
    fn an_unfiltered_response_is_never_returned() {
        let caller = caller(&[Capability::WalletGetWallets]);
        let policy = grant_for(&caller, "get_wallets").unwrap();
        assert_eq!(
            refusal(finish(Some((caller, policy)), "not a wallet list")),
            Refusal::CallerUnavailable("unexpected response type".to_string())
        );
    }

    #[tokio::test]
    async fn signing_is_refused_for_watch_wallets() {
        let (sage, _, _, _dir) = two_wallets().await;
        login_watch_wallet(&sage).await;
        for_each_kind(async |make_id| {
            let caller = grantee(make_id, &[Capability::WalletSendXch]);
            let result = session(&sage, caller.clone()).send_xch(send_xch()).await;
            assert_eq!(refusal(result).code(), "watch_only");
            let result = session(&sage, caller).precheck("send_xch").await;
            assert_eq!(refusal(result).code(), "watch_only");
        })
        .await;
    }

    #[tokio::test]
    async fn extra_checks_apply() {
        let (sage, a, _, _dir) = two_wallets().await;
        login(&sage, a).await;
        for_each_kind(async |make_id| {
            let request: GetHandles = parse(json!({"offset": 0, "limit": 10, "refresh": true}));
            let session = session(&sage, grantee(make_id, &[Capability::WalletGetHandles]));
            assert_eq!(
                refusal(session.get_handles(request).await).code(),
                "invalid_request"
            );
        })
        .await;
    }

    #[tokio::test]
    async fn approval_is_requested_without_running() {
        let (sage, a, _, _dir) = two_wallets().await;
        login(&sage, a).await;
        for_each_kind(async |make_id| {
            let caller = grantee(make_id, &[Capability::WalletSendXch]);
            let id = caller.id.clone();
            let request = approval_request(session(&sage, caller).send_xch(send_xch()).await);
            assert_eq!(request.caller, id);
            assert_eq!(request.operation, "send_xch");
            assert_eq!(request.request, serde_json::to_value(send_xch()).unwrap());
            assert_eq!(request.fingerprint, Some(a));
            assert_eq!(request.network, "testnet11");
        })
        .await;
    }

    #[tokio::test]
    async fn approving_an_offer_covers_its_royalties() {
        let (sage, a, _, _dir) = two_wallets().await;
        login(&sage, a).await;
        let expected = MakeOfferRoyalties {
            xch: 5,
            cats: [("ab".to_string(), 7)].into_iter().collect(),
        };
        let result = session(&sage, caller(&[Capability::WalletCreateOffer]))
            .make_offer_with_royalties(make_offer(), &expected)
            .await;
        let request = approval_request(result);
        assert_eq!(request.operation, "make_offer_with_royalties");
        assert_eq!(
            request.request,
            json!({"offer": make_offer(), "xch": 5, "cats": {"ab": 7}})
        );
    }

    #[tokio::test]
    async fn capability_is_checked_before_the_wallet() {
        let (sage, _, _, _dir) = two_wallets().await;
        for_each_kind(async |make_id| {
            let session = session(&sage, grantee(make_id, &[]));
            assert_eq!(
                refusal(session.get_coins(get_coins()).await).code(),
                "permission_denied"
            );
        })
        .await;
    }

    #[tokio::test]
    async fn precheck_refuses_before_parsing() {
        let (sage, _, _, _dir) = two_wallets().await;
        for_each_kind(async |make_id| {
            let session = session(&sage, grantee(make_id, &[]));
            for operation in ["send_xch", "nope"] {
                assert_eq!(
                    refusal(session.precheck(operation).await).code(),
                    "permission_denied"
                );
            }
        })
        .await;
    }

    #[tokio::test]
    async fn precheck_leaves_the_request_to_the_call() {
        let (sage, a, b, _dir) = two_wallets().await;
        Gate::new(sage.clone())
            .owner()
            .precheck("logout")
            .await
            .unwrap();
        for_each_kind(async |make_id| {
            let mut caller = grantee(make_id, Capability::ALL);
            caller.wallet_scope = only(a);
            let session = session(&sage, caller);
            let code = async |operation| refusal(session.precheck(operation).await).code();

            assert_eq!(code("logout").await, "permission_denied");
            assert_eq!(code("nope").await, "permission_denied");
            session.precheck("get_wallet_address").await.unwrap();

            login(&sage, b).await;
            assert_eq!(code("send_xch").await, "wallet_not_in_scope");
            session.precheck("get_wallet_address").await.unwrap();

            login(&sage, a).await;
            for operation in ["send_xch", "sign_coin_spends", "get_handles"] {
                session.precheck(operation).await.unwrap();
            }

            sage.write().await.logout(Logout {}).await.unwrap();
            assert_eq!(code("send_xch").await, "no_wallet");
        })
        .await;
    }

    #[tokio::test]
    async fn wallet_errors_pass_through() {
        let (sage, _, _, _dir) = two_wallets().await;
        let result = Gate::new(sage).owner().get_coins(get_coins()).await;
        assert!(matches!(
            result,
            Err(GateError::Wallet(sage::Error::NotLoggedIn))
        ));
    }

    #[tokio::test]
    async fn revoked_caller() {
        let (sage, _, _, _dir) = two_wallets().await;
        for_each_kind(async |make_id| {
            let source = TestSource::new(grantee(make_id, Capability::ALL));
            let gate = Gate::new(sage.clone());
            for (error, code) in [
                (CallerLookupError::Revoked, "unauthorized"),
                (CallerLookupError::Unavailable("db".into()), "unavailable"),
            ] {
                source.set(Err(error));
                let result = gate.session(source.clone()).get_version(GetVersion {});
                assert_eq!(refusal(result.await).code(), code);
                let result = gate.session(source.clone()).precheck("get_version").await;
                assert_eq!(refusal(result).code(), code);
            }
        })
        .await;
    }

    /// Revokes the caller while `call` waits for the lock.
    async fn revoked_while_waiting<T, F>(call: impl FnOnce(Session) -> F)
    where
        T: Send + 'static,
        F: Future<Output = Result<T, GateError>> + Send + 'static,
    {
        let (sage, a, _, _dir) = two_wallets().await;
        login(&sage, a).await;
        let source = TestSource::new(caller(&[
            Capability::WalletGetVersion,
            Capability::WalletGetAssetBalance,
            Capability::WalletGetPublicKeys,
            Capability::WalletCreateOffer,
        ]));
        let held = sage.clone().write_owned().await;

        let call = tokio::spawn(call(Gate::new(sage).session(source.clone())));
        tokio::time::sleep(Duration::from_millis(100)).await;
        source.set(Err(CallerLookupError::Revoked));
        drop(held);

        assert_eq!(refusal(call.await.unwrap()).code(), "unauthorized");
    }

    #[tokio::test]
    async fn grants_are_read_after_the_lock_is_taken() {
        revoked_while_waiting(|session| session.get_version(GetVersion {})).await;
        revoked_while_waiting(|session| session.get_asset_balance(parse(json!({})))).await;
        revoked_while_waiting(|session| session.get_public_keys(derivations())).await;
        revoked_while_waiting(|session| async move {
            let expected = MakeOfferRoyalties::default();
            session
                .make_offer_with_royalties(make_offer(), &expected)
                .await
        })
        .await;
        revoked_while_waiting(|session| async move { session.precheck("get_version").await }).await;
    }

    #[tokio::test]
    async fn a_host_operation_runs_with_its_capability() {
        let (sage, a, _, _dir) = two_wallets().await;
        login(&sage, a).await;
        for_each_kind(async |make_id| {
            let caller = grantee(make_id, &[Capability::WalletGetAssetBalance]);
            let response = session(&sage, caller)
                .get_asset_balance(parse(json!({})))
                .await
                .unwrap();
            assert_eq!(response.spendable_coin_count, 0);
        })
        .await;
    }

    #[tokio::test]
    async fn automatic_sends_run_without_approval_except_to_handles() {
        let (sage, a, _, _dir) = two_wallets().await;
        login(&sage, a).await;
        let caller = caller(&[
            Capability::WalletSendXch,
            Capability::WalletSendXchAutoSubmit,
        ]);
        let result = session(&sage, caller.clone()).send_xch(send_xch()).await;
        assert!(matches!(result, Err(GateError::Wallet(_))), "{result:?}");

        let mut to_handle = send_xch();
        to_handle.address = "@alice".to_string();
        let request = approval_request(session(&sage, caller).send_xch(to_handle).await);
        assert_eq!(request.request["address"], "@alice");
    }

    /// Whatever its source reports, even with an approval.
    #[tokio::test]
    async fn an_agent_never_gets_the_secret_key_or_automatic_sends() {
        let (sage, a, _, _dir) = two_wallets().await;
        login(&sage, a).await;
        let agent = grantee(CallerId::Agent, Capability::ALL);
        assert_eq!(
            refusal(
                session(&sage, agent.clone())
                    .precheck("make_app_partial_offer")
                    .await
            )
            .code(),
            "permission_denied"
        );

        let submit = SendXch {
            auto_submit: true,
            ..send_xch()
        };
        approval_request(session(&sage, agent.clone()).send_xch(submit).await);

        let secret_key = || GetSecretKey { fingerprint: a };
        assert_eq!(
            refusal(
                session(&sage, agent.clone())
                    .precheck("get_secret_key")
                    .await
            )
            .code(),
            "permission_denied"
        );
        let result = session(&sage, agent.clone())
            .get_secret_key(secret_key())
            .await;
        assert_eq!(refusal(result).code(), "permission_denied");

        let approval = approve(
            ApprovalRequest {
                handle_wallet: None,
                caller: agent.id.clone(),
                operation: "get_secret_key",
                request: serde_json::to_value(secret_key()).unwrap(),
                fingerprint: Some(a),
                network: sage.read().await.network().name.clone(),
            },
            None,
        );
        let result = session(&sage, agent)
            .with_approval(approval)
            .get_secret_key(secret_key())
            .await;
        assert_eq!(refusal(result).code(), "permission_denied");
    }

    #[tokio::test]
    async fn the_owner_cannot_use_an_approval() {
        let (sage, a, _, _dir) = two_wallets().await;
        login(&sage, a).await;
        let approval = approved_signing(&sage, caller(&[Capability::WalletSignMessage])).await;
        let result = Gate::new(sage)
            .owner()
            .with_approval(approval)
            .sign_message_with_public_key(sign_message("a"))
            .await;
        assert_eq!(refusal(result).code(), "approval_invalid");
    }

    #[tokio::test]
    async fn preparing_a_send_needs_no_approval_but_cannot_submit() {
        let (sage, a, _, _dir) = two_wallets().await;
        login(&sage, a).await;
        let submit = || SendXch {
            auto_submit: true,
            ..send_xch()
        };
        for_each_kind(async |make_id| {
            let prepare = grantee(make_id, &[Capability::WalletPrepareTransactions]);
            session(&sage, prepare.clone())
                .precheck("send_xch")
                .await
                .unwrap();
            // The address is invalid, so a wallet error shows that it ran.
            let result = session(&sage, prepare.clone()).send_xch(send_xch()).await;
            assert!(matches!(result, Err(GateError::Wallet(_))), "{result:?}");
            let result = session(&sage, prepare.clone()).send_xch(submit()).await;
            assert_eq!(refusal(result).code(), "permission_denied");

            for operation in [
                "issue_cat",
                "create_transaction",
                "take_offer",
                "make_offer",
            ] {
                let result = session(&sage, prepare.clone()).precheck(operation).await;
                assert_eq!(refusal(result).code(), "permission_denied", "{operation}");
            }

            let to_handle = || SendXch {
                address: "@alice".to_string(),
                ..send_xch()
            };
            let result = session(&sage, prepare.clone()).send_xch(to_handle()).await;
            assert_eq!(refusal(result).code(), "permission_denied");

            // Submitting or using a handle still needs approval if the caller may also send.
            let mut both = prepare;
            both.capabilities.insert(Capability::WalletSendXch);
            let result = session(&sage, both.clone()).send_xch(send_xch()).await;
            assert!(matches!(result, Err(GateError::Wallet(_))), "{result:?}");
            approval_request(session(&sage, both.clone()).send_xch(submit()).await);
            approval_request(session(&sage, both).send_xch(to_handle()).await);
        })
        .await;
    }

    #[tokio::test]
    async fn an_approved_request_runs() {
        let (sage, a, _, _dir) = two_wallets().await;
        login(&sage, a).await;
        for_each_kind(async |make_id| {
            let caller = grantee(make_id, &[Capability::WalletSignMessage]);
            let approval = approved_signing(&sage, caller.clone()).await;
            let result = session(&sage, caller)
                .with_approval(approval)
                .sign_message_with_public_key(sign_message("a"))
                .await;
            assert_signing_ran(result);
        })
        .await;
    }

    #[tokio::test]
    async fn another_request() {
        let (sage, a, _, _dir) = two_wallets().await;
        login(&sage, a).await;
        for_each_kind(async |make_id| {
            let caller = grantee(make_id, &[Capability::WalletSignMessage]);
            let approval = approved_signing(&sage, caller.clone()).await;
            let result = session(&sage, caller)
                .with_approval(approval)
                .sign_message_with_public_key(sign_message("b"))
                .await;
            assert_eq!(refusal(result).code(), "approval_invalid");
        })
        .await;
    }

    #[tokio::test]
    async fn another_operation() {
        let (sage, a, _, _dir) = two_wallets().await;
        login(&sage, a).await;
        for_each_kind(async |make_id| {
            let caller = grantee(
                make_id,
                &[Capability::WalletSignMessage, Capability::WalletSendXch],
            );
            let signing = request_signing(&sage, caller.clone()).await;
            // The same request, so only the operation differs.
            let same_request = ApprovalRequest {
                request: json!(send_xch()),
                ..signing.clone()
            };
            for request in [signing, same_request] {
                let result = session(&sage, caller.clone())
                    .with_approval(approve(request, None))
                    .send_xch(send_xch())
                    .await;
                assert_eq!(refusal(result).code(), "approval_invalid");
            }
        })
        .await;
    }

    #[tokio::test]
    async fn another_caller() {
        let (sage, a, _, _dir) = two_wallets().await;
        login(&sage, a).await;
        let agent = grantee(CallerId::Agent, &[Capability::WalletSignMessage]);
        for other in [
            CallerId::Agent("b".to_string()),
            CallerId::App("a".to_string()),
        ] {
            let approval = approved_signing(&sage, agent.clone()).await;
            let other = Caller {
                id: other,
                ..agent.clone()
            };
            let result = session(&sage, other)
                .with_approval(approval)
                .sign_message_with_public_key(sign_message("a"))
                .await;
            assert_eq!(refusal(result).code(), "approval_invalid");
        }
    }

    #[tokio::test]
    async fn wallet_switched() {
        let (sage, a, b, _dir) = two_wallets().await;
        for_each_kind(async |make_id| {
            login(&sage, a).await;
            let caller = grantee(make_id, &[Capability::WalletSignMessage]);
            let approval = approved_signing(&sage, caller.clone()).await;
            login(&sage, b).await;
            let result = session(&sage, caller)
                .with_approval(approval)
                .sign_message_with_public_key(sign_message("a"))
                .await;
            assert_eq!(refusal(result).code(), "wallet_changed");
        })
        .await;
    }

    #[tokio::test]
    async fn network_switched() {
        let (sage, a, _, _dir) = two_wallets().await;
        login(&sage, a).await;
        let caller = caller(&[Capability::WalletSignMessage]);
        let approval = approved_signing(&sage, caller.clone()).await;
        Gate::new(sage.clone())
            .owner()
            .set_network_override(SetNetworkOverride {
                fingerprint: a,
                name: Some("mainnet".to_string()),
            })
            .await
            .unwrap();
        let result = session(&sage, caller)
            .with_approval(approval)
            .sign_message_with_public_key(sign_message("a"))
            .await;
        assert_eq!(refusal(result).code(), "wallet_changed");
    }

    #[tokio::test]
    async fn expired_before_use() {
        let (sage, a, _, _dir) = two_wallets().await;
        login(&sage, a).await;
        let caller = caller(&[Capability::WalletSignMessage]);
        // Expiry is reported even if the request differs too.
        for message in ["a", "b"] {
            let request = request_signing(&sage, caller.clone()).await;
            let mut queue = ApprovalQueue::default();
            let id = queue
                .insert(Pendable::Operation(request), (), 0, 1)
                .unwrap();
            let (approval, ()) = queue.take(&id).unwrap().approve(None, 0).unwrap();
            let result = session(&sage, caller.clone())
                .with_approval(approval.unwrap())
                .sign_message_with_public_key(sign_message(message))
                .await;
            assert_eq!(refusal(result).code(), "approval_expired");
        }
    }

    /// Transports stamp approvals in milliseconds, so the gate's clock must use them too.
    #[tokio::test]
    async fn expired_a_second_ago() {
        let (sage, a, _, _dir) = two_wallets().await;
        login(&sage, a).await;
        let caller = caller(&[Capability::WalletSignMessage]);
        let request = request_signing(&sage, caller.clone()).await;
        let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
        let created_ms = u64::try_from(now.as_millis()).unwrap() - 2_000;
        let mut queue = ApprovalQueue::default();
        let id = queue
            .insert(Pendable::Operation(request), (), created_ms, 1_000)
            .unwrap();
        let pending = queue.take(&id).unwrap();
        let (approval, ()) = pending.approve(None, created_ms).unwrap();
        let result = session(&sage, caller)
            .with_approval(approval.unwrap())
            .sign_message_with_public_key(sign_message("a"))
            .await;
        assert_eq!(refusal(result).code(), "approval_expired");
    }

    #[tokio::test]
    async fn grant_revoked_after_approval() {
        let (sage, a, b, _dir) = two_wallets().await;
        login(&sage, a).await;
        for_each_kind(async |make_id| {
            let before = grantee(make_id, &[Capability::WalletSignMessage]);
            let narrowed = Caller {
                wallet_scope: only(b),
                ..before.clone()
            };
            for (after, code) in [
                (Ok(grantee(make_id, &[])), "permission_denied"),
                (Ok(narrowed), "wallet_not_in_scope"),
                (Err(CallerLookupError::Revoked), "unauthorized"),
            ] {
                let source = TestSource::new(before.clone());
                let approval = approved_signing(&sage, before.clone()).await;
                let session = Gate::new(sage.clone())
                    .session(source.clone())
                    .with_approval(approval);
                source.set(after);
                let result = session
                    .sign_message_with_public_key(sign_message("a"))
                    .await;
                assert_eq!(refusal(result).code(), code);
            }
        })
        .await;
    }

    #[tokio::test]
    async fn an_approval_does_not_let_a_watch_wallet_sign() {
        let (sage, a, _, _dir) = two_wallets().await;
        login(&sage, a).await;
        let caller = caller(&[Capability::WalletSignMessage]);
        let approval = approved_signing(&sage, caller.clone()).await;
        login_watch_wallet(&sage).await;
        let result = session(&sage, caller)
            .with_approval(approval)
            .sign_message_with_public_key(sign_message("a"))
            .await;
        assert_eq!(refusal(result).code(), "watch_only");
    }

    #[tokio::test]
    async fn the_user_can_change_only_the_fee() {
        let (sage, a, _, _dir) = two_wallets().await;
        login(&sage, a).await;
        for_each_kind(async |make_id| {
            let caller = grantee(make_id, &[Capability::WalletSendXch]);
            let send_after_new_fee = async |edit: fn(&mut SendXch)| {
                let result = session(&sage, caller.clone()).send_xch(send_xch()).await;
                let change = ApprovalChange::SendXch {
                    fee: 5,
                    confirmed_address: None,
                };
                let approval = approve(approval_request(result), Some(change));
                let mut send: SendXch = parse(approval.request().request.clone());
                edit(&mut send);
                session(&sage, caller.clone())
                    .with_approval(approval)
                    .send_xch(send)
                    .await
            };
            // It ran, and the wallet refused the made-up address.
            let result = send_after_new_fee(|_| {}).await;
            assert!(matches!(result, Err(GateError::Wallet(_))), "{result:?}");

            let edits: [fn(&mut SendXch); 3] = [
                |send| send.fee = Amount::Number(0),
                |send| send.amount = Amount::Number(2),
                |send| send.address.push('d'),
            ];
            for edit in edits {
                let result = send_after_new_fee(edit).await;
                assert_eq!(refusal(result).code(), "approval_invalid");
            }
        })
        .await;
    }

    #[tokio::test]
    async fn only_the_user_can_confirm_a_handle() {
        let (sage, a, _, _dir) = two_wallets().await;
        login(&sage, a).await;
        let confirmed = HandleConfirmation {
            handle: "@alice".to_string(),
            address: "txch1alice".to_string(),
        };
        for_each_kind(async |make_id| {
            let caller = grantee(make_id, Capability::ALL);
            let mut send = send_xch();
            send.address = "@alice".to_string();
            let asked = session(&sage, caller.clone()).send_xch(send.clone()).await;
            let change = ApprovalChange::SendXch {
                fee: 0,
                confirmed_address: Some(confirmed.address.clone()),
            };
            let approval = approve(approval_request(asked), Some(change));

            send.confirmed_handles.push(confirmed.clone());
            let result = session(&sage, caller.clone()).send_xch(send.clone()).await;
            assert_eq!(refusal(result).code(), "invalid_request");
            let transfer: TransferNfts = parse(json!({
                "nft_ids": [], "address": "@alice", "fee": 0, "confirmed_handles": [confirmed]
            }));
            let result = session(&sage, caller.clone()).transfer_nfts(transfer).await;
            assert_eq!(refusal(result).code(), "invalid_request");

            let result = session(&sage, caller)
                .with_approval(approval)
                .send_xch(send)
                .await;
            assert!(matches!(result, Err(GateError::Wallet(_))), "{result:?}");
        })
        .await;
    }

    #[tokio::test]
    async fn secret_key_is_for_the_wallet_shown() {
        let (sage, a, b, _dir) = two_wallets().await;
        let caller = caller(&[Capability::WalletGetSecretKey]);
        for (fingerprint, code) in [(a, "wallet_not_in_scope"), (b, "approval_invalid")] {
            login(&sage, a).await;
            let result = session(&sage, caller.clone())
                .get_secret_key(GetSecretKey { fingerprint: a })
                .await;
            let approval = approve(approval_request(result), None);
            login(&sage, b).await;
            let result = session(&sage, caller.clone())
                .with_approval(approval)
                .get_secret_key(GetSecretKey { fingerprint })
                .await;
            assert_eq!(refusal(result).code(), code);
        }
    }

    #[tokio::test]
    async fn an_unneeded_approval_is_still_checked() {
        let (sage, a, _, _dir) = two_wallets().await;
        login(&sage, a).await;
        let caller = caller(&[Capability::WalletSignMessage, Capability::WalletGetVersion]);
        let approval = approved_signing(&sage, caller.clone()).await;
        let result = session(&sage, caller)
            .with_approval(approval)
            .get_version(GetVersion {})
            .await;
        assert_eq!(refusal(result).code(), "approval_invalid");
    }

    /// Approves a send on wallet A, then runs it after automatic sends were granted.
    async fn send_after_automatic_sends_were_granted(
        switch_wallet: bool,
    ) -> Result<TransactionResponse, GateError> {
        let (sage, a, b, _dir) = two_wallets().await;
        login(&sage, a).await;
        let source = TestSource::new(caller(&[Capability::WalletSendXch]));
        let gate = Gate::new(sage.clone());
        let result = gate.session(source.clone()).send_xch(send_xch()).await;
        let approval = approve(approval_request(result), None);

        source.set(Ok(caller(&[
            Capability::WalletSendXch,
            Capability::WalletSendXchAutoSubmit,
        ])));
        if switch_wallet {
            login(&sage, b).await;
        }
        gate.session(source)
            .with_approval(approval)
            .send_xch(send_xch())
            .await
    }

    #[tokio::test]
    async fn an_approved_send_stays_on_its_wallet_once_automatic() {
        let result = send_after_automatic_sends_were_granted(true).await;
        assert_eq!(refusal(result).code(), "wallet_changed");

        let result = send_after_automatic_sends_were_granted(false).await;
        assert!(matches!(result, Err(GateError::Wallet(_))), "{result:?}");
    }

    /// Compiles only if the futures can be spawned.
    #[tokio::test]
    async fn session_futures_are_send() {
        fn assert_send(_: &impl Send) {}

        let (sage, _, _, _dir) = two_wallets().await;
        let gate = Gate::new(sage);
        let session = gate.owner();
        assert_send(&session.precheck("login"));
        assert_send(&gate.owner().login(Login { fingerprint: 1 }));
        assert_send(&gate.owner().send_xch(send_xch()));
        assert_send(&gate.owner().get_public_keys(derivations()));
        assert_send(&gate.owner().get_asset_balance(parse(json!({}))));
        let royalties = MakeOfferRoyalties::default();
        assert_send(
            &gate
                .owner()
                .make_offer_with_royalties(make_offer(), &royalties),
        );
    }

    struct Bad;

    impl GateRequest for Bad {
        fn facts(&self) -> RequestFacts<'_> {
            RequestFacts::default()
        }
    }

    impl Serialize for Bad {
        fn serialize<S: Serializer>(&self, _: S) -> Result<S::Ok, S::Error> {
            Err(S::Error::custom("bad"))
        }
    }

    #[tokio::test]
    async fn a_request_that_cannot_be_serialized_is_refused() {
        let (sage, _, _, _dir) = two_wallets().await;
        let sage = sage.read().await;
        let grantee = Subject::Grantee(TestSource::new(caller(Capability::ALL)));
        let approval = Pendable::Operation(ApprovalRequest {
            handle_wallet: None,
            caller: CallerId::App("a".to_string()),
            operation: "get_version",
            request: Value::Null,
            fingerprint: None,
            network: "testnet11".to_string(),
        });
        let mut queue = ApprovalQueue::default();
        let id = queue.insert(approval, (), 0, APPROVAL_TIMEOUT_MS).unwrap();
        let (approval, ()) = queue.take(&id).unwrap().approve(None, 0).unwrap();
        let result = allow(&grantee, approval, &sage, "get_version", &Bad).await;
        assert_eq!(refusal(result).code(), "invalid_request");
        assert!(
            allow(&Subject::Owner, None, &sage, "get_version", &Bad)
                .await
                .unwrap()
                .is_none()
        );
    }

    /// The owner is never checked, so a request that a grantee would be refused for is let through.
    #[tokio::test]
    async fn the_owner_is_allowed_every_operation() {
        let (sage, _, _, _dir) = two_wallets().await;
        let sage = sage.read().await;
        let operations: Vec<_> = operations().collect();
        assert!(!operations.is_empty());

        for operation in operations {
            let allowed = allow(&Subject::Owner, None, &sage, operation, &Bad).await;
            assert!(
                matches!(allowed, Ok(None)),
                "the owner was not allowed `{operation}`"
            );
        }
    }

    /// The refusal names the operation, so this shows each method is checked as itself.
    #[tokio::test]
    async fn host_operations_are_checked_as_themselves() {
        let (sage, a, _, _dir) = two_wallets().await;
        login(&sage, a).await;
        let denied = || session(&sage, caller(&[]));
        let assert_denied = |refusal: Refusal, operation: &str| {
            assert_eq!(
                refusal,
                Refusal::PermissionDenied {
                    operation: operation.to_string()
                }
            );
        };

        assert_denied(
            refusal(denied().get_public_keys(derivations()).await),
            "get_public_keys",
        );
        assert_denied(
            refusal(denied().get_token_names(vec![[0; 32]]).await),
            "get_token_names",
        );
        let balance: GetAssetBalance = parse(json!({}));
        assert_denied(
            refusal(denied().get_asset_balance(balance).await),
            "get_asset_balance",
        );
        let coins: GetAssetCoins = parse(json!({}));
        assert_denied(
            refusal(denied().get_asset_coins(coins).await),
            "get_asset_coins",
        );
        let filter: FilterUnlockedCoins = parse(json!({"coin_ids": []}));
        assert_denied(
            refusal(denied().filter_unlocked_coins(filter).await),
            "filter_unlocked_coins",
        );
        let royalties = MakeOfferRoyalties::default();
        assert_denied(
            refusal(
                denied()
                    .make_offer_with_royalties(make_offer(), &royalties)
                    .await,
            ),
            "make_offer_with_royalties",
        );
        for_each_kind(async |make_id| {
            let everything = session(&sage, grantee(make_id, Capability::ALL));
            assert_denied(
                refusal(everything.make_offer_royalties(make_offer()).await),
                "make_offer_royalties",
            );
        })
        .await;
        let message: SignMessageWithPublicKey = parse(json!({"message": "", "publicKey": ""}));
        assert_denied(
            refusal(denied().sign_message_with_public_key(message).await),
            "sign_message_with_public_key",
        );
        let bundle: SendTransactionImmediately =
            parse(json!({"spend_bundle": {"coin_spends": [], "aggregated_signature": ""}}));
        assert_denied(
            refusal(denied().send_transaction_immediately(bundle).await),
            "send_transaction_immediately",
        );
    }

    #[tokio::test]
    async fn public_keys_are_the_derivations_keys() {
        let (sage, a, _, _dir) = two_wallets().await;
        login(&sage, a).await;
        let owner = || Gate::new(sage.clone()).owner();
        owner()
            .increase_derivation_index(parse(json!({"hardened": false, "index": 2})))
            .await
            .unwrap();
        let expected = owner().get_derivations(derivations()).await.unwrap();
        let expected: Vec<_> = expected
            .derivations
            .into_iter()
            .filter_map(|d| d.public_key)
            .collect();
        assert_eq!(expected.len(), 2);

        let keys = session(&sage, caller(&[Capability::WalletGetPublicKeys]))
            .get_public_keys(derivations())
            .await
            .unwrap();
        assert_eq!(keys, expected);
    }
}
