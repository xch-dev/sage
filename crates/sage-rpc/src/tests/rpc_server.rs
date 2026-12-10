//! The RPC server reports a port it can't bind, and whether it's still running.

use std::net::TcpListener;

use anyhow::{Result, bail};
use tokio::task::JoinHandle;

use crate::RpcServer;

use super::TestApp;

async fn use_port(app: &TestApp, port: u16) {
    app.sage.write().await.config.rpc.port = port;
}

fn free_port() -> Result<u16> {
    Ok(TcpListener::bind("127.0.0.1:0")?.local_addr()?.port())
}

#[tokio::test]
async fn test_start_reports_a_port_in_use() -> Result<()> {
    let app = TestApp::new().await?;

    let taken = TcpListener::bind("127.0.0.1:0")?;
    let port = taken.local_addr()?.port();
    use_port(&app, port).await;

    let mut server = RpcServer::default();
    let error = format!("{:#}", server.start(app.sage.clone()).await.unwrap_err());

    assert!(error.contains(&format!("port {port}")), "{error}");
    assert!(!server.is_running().await);
    assert_eq!(server.error(), Some(error.as_str()));

    // Starting again once the port is free clears the error.
    drop(taken);
    server.start(app.sage.clone()).await?;
    assert!(server.is_running().await);
    assert_eq!(server.error(), None);

    Ok(())
}

#[tokio::test]
async fn test_restart_releases_the_old_port() -> Result<()> {
    let app = TestApp::new().await?;
    let first = free_port()?;
    use_port(&app, first).await;

    let mut server = RpcServer::default();
    server.start(app.sage.clone()).await?;
    assert!(TcpListener::bind(("127.0.0.1", first)).is_err());

    // Starting again on the same port stops the old server first, rather than failing to bind.
    server.start(app.sage.clone()).await?;
    assert!(server.is_running().await);

    // After a port change, the old port is released.
    let second = free_port()?;
    use_port(&app, second).await;
    server.start(app.sage.clone()).await?;
    assert!(server.is_running().await);
    drop(TcpListener::bind(("127.0.0.1", first))?);
    assert!(TcpListener::bind(("127.0.0.1", second)).is_err());

    server.stop().await;
    assert!(!server.is_running().await);
    drop(TcpListener::bind(("127.0.0.1", second))?);

    Ok(())
}

#[tokio::test]
async fn test_a_server_that_stopped_is_not_running() -> Result<()> {
    let mut server = RpcServer {
        task: Some(tokio::spawn(async { bail!("the listener failed") })),
        error: None,
    };

    while !server.task.as_ref().is_some_and(JoinHandle::is_finished) {
        tokio::task::yield_now().await;
    }

    assert!(!server.is_running().await);
    assert_eq!(server.error(), Some("the listener failed"));

    // Stopping clears the error.
    server.stop().await;
    assert_eq!(server.error(), None);

    Ok(())
}
