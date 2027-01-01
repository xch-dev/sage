use std::{io, sync::Arc, time::Duration};

use rmcp::model::CallToolRequestParams;
use tokio::{
    io::{AsyncReadExt, AsyncWrite},
    sync::{Semaphore, oneshot},
    task::JoinSet,
    time::{sleep, timeout},
};
use tracing::{debug, error, warn};

use crate::{
    ANSWER_TIMEOUT, AgentMcpHandler, AgentRef, ConnectionLimits, LauncherAnswer, LauncherListener,
    MAX_ANSWER_LEN, MAX_REQUEST_LEN, ServerStream, ToolError, authenticate_launcher, read_message,
    record_agent_use, tool_error, write_message,
};

/// How long a launcher may take to take its answer.
const DELIVERY_TIMEOUT: Duration = Duration::from_secs(30);

/// Answers launchers until told to stop. Each connection carries one call.
pub(crate) async fn serve_launchers(
    mut listener: LauncherListener,
    handler: AgentMcpHandler,
    limits: ConnectionLimits,
    mut shutdown: oneshot::Receiver<()>,
) {
    let slots = Arc::new(Semaphore::new(limits.connections));
    let mut connections = JoinSet::new();

    loop {
        let accept = async {
            let slot = slots.clone().acquire_owned().await;
            (slot, listener.accept().await)
        };
        tokio::select! {
            _ = &mut shutdown => break,
            Some(_) = connections.join_next() => {}
            (slot, accepted) = accept => match accepted {
                Ok(stream) => {
                    let handler = handler.clone();
                    connections.spawn(async move {
                        let _slot = slot;
                        if let Err(err) = serve_launcher(stream, &handler, limits).await {
                            debug!("agent launcher connection ended: {err:#}");
                        }
                    });
                }
                Err(err) => {
                    warn!("failed to accept an agent launcher: {err}");
                    sleep(Duration::from_millis(100)).await;
                }
            }
        }
    }

    drop(listener);
    // Lets agents hear why their calls ended.
    let answered = async { while connections.join_next().await.is_some() {} };
    let _ = timeout(ANSWER_TIMEOUT, answered).await;
}

async fn serve_launcher(
    mut stream: ServerStream,
    handler: &AgentMcpHandler,
    limits: ConnectionLimits,
) -> anyhow::Result<()> {
    let store = handler.broker.store();
    let receive = async {
        let token_hash = authenticate_launcher(&mut stream, store).await?;
        let request = read_message(&mut stream, MAX_REQUEST_LEN).await?;
        anyhow::Ok((token_hash, request))
    };
    let (token_hash, request) = timeout(limits.header_timeout, receive).await??;

    // Runs to the end even if the server stops meanwhile, as over HTTP. Sage has to record a
    // transaction that it has already broadcast.
    let handler = handler.clone();
    let call = tokio::spawn(async move { answer(&handler, token_hash, request).await });
    let answer = call.await?;

    let deliver = async {
        send_answer(&mut stream, &answer).await?;
        // The launcher hangs up once it has the answer. On Windows, closing first could lose it.
        let _ = stream.read_u8().await;
        anyhow::Ok(())
    };
    timeout(DELIVERY_TIMEOUT, deliver).await?
}

async fn send_answer(
    stream: &mut (impl AsyncWrite + Unpin),
    answer: &LauncherAnswer,
) -> io::Result<()> {
    match write_message(stream, answer, MAX_ANSWER_LEN).await {
        // Found out before anything was sent.
        Err(err) if err.kind() == io::ErrorKind::InvalidData => {
            let refusal = refusal(
                "result_too_large",
                "The result is too large to send. Ask for less at a time.",
            );
            write_message(stream, &refusal, MAX_ANSWER_LEN).await
        }
        result => result,
    }
}

async fn answer(
    handler: &AgentMcpHandler,
    token_hash: String,
    request: CallToolRequestParams,
) -> LauncherAnswer {
    let store = handler.broker.store();
    let agent = match store.find_agent_by_token_hash(&token_hash).await {
        Ok(Some(agent)) => agent,
        Ok(None) => return refusal("unauthorized", "access has been revoked"),
        Err(err) => {
            error!("agent lookup failed: {err:#}");
            return refusal(
                "sage_unavailable",
                "Sage couldn't check this agent's access.",
            );
        }
    };
    record_agent_use(store, &agent).await;

    let agent = AgentRef {
        id: agent.id,
        token_hash,
    };
    match handler.call(&agent, request).await {
        Ok(result) => LauncherAnswer::Result(result),
        Err(err) => LauncherAnswer::Error(err),
    }
}

/// Said in full, so that the agent knows nothing ran.
fn refusal(code: &'static str, message: &str) -> LauncherAnswer {
    LauncherAnswer::Result(tool_error(&ToolError::new(code, message)))
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use rmcp::model::{CallToolResult, ContentBlock};
    use sage::Sage;
    use sage_auth::Gate;
    use tempfile::tempdir;
    use tokio::{io::AsyncReadExt, sync::RwLock, time::Instant};

    use super::*;
    use crate::{AgentBroker, LauncherEndpoint, NoHost, open_store};

    #[tokio::test]
    async fn an_answer_that_is_too_large_is_explained() {
        let result = CallToolResult::success(vec![ContentBlock::text("a".repeat(40 << 20))]);
        let mut sent = Vec::new();
        send_answer(&mut sent, &LauncherAnswer::Result(result))
            .await
            .unwrap();
        let answer: LauncherAnswer = read_message(&mut sent.as_slice(), MAX_ANSWER_LEN)
            .await
            .unwrap();
        let LauncherAnswer::Result(result) = answer else {
            panic!("{answer:?}");
        };
        let text = &result.content[0].as_text().unwrap().text;
        assert!(text.starts_with("result_too_large"), "{text}");
    }

    #[tokio::test]
    async fn a_silent_launcher_is_dropped_and_makes_room() {
        let dir = tempdir().unwrap();
        let gate = Gate::new(Arc::new(RwLock::new(Sage::new(dir.path(), true))));
        let handler = AgentMcpHandler {
            broker: AgentBroker::new(gate, open_store(dir.path()).await, Arc::new(NoHost)),
            version: "test".to_string(),
        };
        let limits = ConnectionLimits {
            header_timeout: Duration::from_millis(300),
            connections: 1,
        };
        let endpoint = LauncherEndpoint::new(dir.path());
        let listener = LauncherListener::bind(&endpoint).unwrap();
        let (_shutdown, shutdown) = oneshot::channel();
        tokio::spawn(serve_launchers(listener, handler, limits, shutdown));

        // The second one gets the only slot after the first times out.
        let started = Instant::now();
        for turn in 1..=2 {
            let mut silent = endpoint.connect().await.unwrap();
            let closed = timeout(Duration::from_secs(5), silent.read_u8()).await;
            closed.expect("it is closed").unwrap_err();
            assert!(started.elapsed() >= limits.header_timeout * turn);
        }
    }
}
