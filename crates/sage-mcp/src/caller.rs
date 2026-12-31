use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

use async_trait::async_trait;
use sage_auth::{Caller, CallerId, CallerLookupError, CallerSource};

use crate::{Agent, AgentStore};

/// The agent that holds a token, as the gate sees it. Nobody holds one while the server is stopped,
/// so that a call which was already waiting is refused as well. Looked up by the
/// token rather than the agent's ID, so that a call made with a replaced token is refused even if it
/// was already waiting.
pub(crate) struct AgentCallerSource {
    store: AgentStore,
    /// Whether the server is running.
    serving: Arc<AtomicBool>,
    token_hash: String,
}

impl AgentCallerSource {
    pub(crate) fn new(store: AgentStore, serving: Arc<AtomicBool>, token_hash: String) -> Self {
        Self {
            store,
            serving,
            token_hash,
        }
    }
}

impl AgentCallerSource {
    /// The agent's own record, if it may do anything now.
    pub(crate) async fn agent(&self) -> Result<Agent, CallerLookupError> {
        let unreadable = |err| {
            tracing::error!("agent lookup failed: {err:#}");
            CallerLookupError::Unavailable("the agents database can't be read".to_string())
        };
        if !self.serving.load(Ordering::SeqCst) {
            return Err(CallerLookupError::ServerStopped);
        }
        let agent = self
            .store
            .find_agent_by_token_hash(&self.token_hash)
            .await
            .map_err(unreadable)?
            .ok_or(CallerLookupError::Revoked)?;
        if agent.paused {
            return Err(CallerLookupError::Paused);
        }
        Ok(agent)
    }
}

#[async_trait]
impl CallerSource for AgentCallerSource {
    async fn resolve(&self) -> Result<Caller, CallerLookupError> {
        let agent = self.agent().await?;
        Ok(Caller {
            id: CallerId::Agent(agent.id),
            capabilities: agent.capabilities,
            wallet_scope: agent.wallet_scope,
        })
    }
}

#[cfg(test)]
mod tests {
    use sage_auth::{Capability::*, WalletScope};
    use tempfile::tempdir;

    use super::*;
    use crate::{AgentEdit, agent, open_store};

    #[tokio::test]
    async fn the_caller_is_the_agent_as_it_is_now() {
        let dir = tempdir().unwrap();
        let store = open_store(dir.path()).await;
        let agent = agent(&[WalletGetCoins], WalletScope::AllWallets);
        store.insert_agent(&agent, "old").await.unwrap();
        let serving = Arc::new(AtomicBool::new(true));
        let source =
            |token: &str| AgentCallerSource::new(store.clone(), serving.clone(), token.to_string());
        let old = source("old");

        let mut expected = Caller {
            id: CallerId::Agent(agent.id.clone()),
            capabilities: [WalletGetCoins].into(),
            wallet_scope: WalletScope::AllWallets,
        };
        assert_eq!(old.resolve().await, Ok(expected.clone()));

        expected.capabilities = [WalletGetVersion].into();
        expected.wallet_scope = WalletScope::SelectedWallets {
            fingerprints: vec![7],
        };
        let edit = AgentEdit {
            capabilities: expected.capabilities.clone(),
            wallet_scope: expected.wallet_scope.clone(),
            ..agent.edit()
        };
        store
            .update_agent(&agent.id, &edit, agent.updated_at_ms)
            .await
            .unwrap();
        assert_eq!(old.resolve().await, Ok(expected.clone()));

        store.set_agent_paused(&agent.id, true).await.unwrap();
        assert_eq!(old.resolve().await, Err(CallerLookupError::Paused));
        store.set_agent_paused(&agent.id, false).await.unwrap();
        assert_eq!(old.resolve().await, Ok(expected.clone()));

        store.set_agent_token_hash(&agent.id, "new").await.unwrap();
        assert_eq!(old.resolve().await, Err(CallerLookupError::Revoked));

        let source = source("new");
        assert_eq!(source.resolve().await, Ok(expected));

        serving.store(false, Ordering::SeqCst);
        assert_eq!(
            source.resolve().await,
            Err(CallerLookupError::ServerStopped)
        );
        serving.store(true, Ordering::SeqCst);

        store.delete_agent(&agent.id).await.unwrap();
        assert_eq!(source.resolve().await, Err(CallerLookupError::Revoked));

        store.close().await;
        assert!(matches!(
            source.resolve().await,
            Err(CallerLookupError::Unavailable(_))
        ));
    }
}
