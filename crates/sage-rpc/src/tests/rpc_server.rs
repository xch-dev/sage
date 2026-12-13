//! The RPC server reports a port it can't bind, and whether it's still running.

use std::net::TcpListener;

use anyhow::{Result, bail};
use axum_server::Handle;
use reqwest::Identity;
use sage_api::{GetVersion, RpcStatus};
use sage_client::Client;
use tokio::task::JoinHandle;

use crate::RpcServer;

use super::TestApp;

async fn use_port(app: &TestApp, port: u16) {
    app.sage.write().await.config.rpc.port = port;
}

fn free_port() -> Result<u16> {
    Ok(TcpListener::bind("127.0.0.1:0")?.local_addr()?.port())
}

/// A client with the wallet's certificate, as `sage-cli` uses.
async fn client(app: &TestApp, port: u16) -> Result<Client> {
    let ssl = app.sage.read().await.path.join("ssl");
    let mut pem = std::fs::read(ssl.join("wallet.crt"))?;
    pem.extend(std::fs::read(ssl.join("wallet.key"))?);

    Ok(Client::from_addr_and_identity(
        ([127, 0, 0, 1], port).into(),
        Identity::from_pem(&pem)?,
    )?)
}

async fn stopped_task(task: JoinHandle<Result<()>>) -> RpcServer {
    while !task.is_finished() {
        tokio::task::yield_now().await;
    }

    RpcServer {
        running: Some((task, Handle::new())),
        error: None,
    }
}

fn running() -> RpcStatus {
    RpcStatus {
        running: true,
        error: None,
    }
}

fn stopped() -> RpcStatus {
    RpcStatus {
        running: false,
        error: None,
    }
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
    assert_eq!(
        server.status().await,
        RpcStatus {
            running: false,
            error: Some(error),
        }
    );

    // Starting again once the port is free clears the error.
    drop(taken);
    server.start(app.sage.clone()).await?;
    assert_eq!(server.status().await, running());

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
    assert_eq!(server.status().await, running());

    // After a port change, the old port is released.
    let second = free_port()?;
    use_port(&app, second).await;
    server.start(app.sage.clone()).await?;
    assert_eq!(server.status().await, running());
    drop(TcpListener::bind(("127.0.0.1", first))?);
    assert!(TcpListener::bind(("127.0.0.1", second)).is_err());

    server.stop().await;
    assert_eq!(server.status().await, stopped());
    drop(TcpListener::bind(("127.0.0.1", second))?);

    Ok(())
}

#[tokio::test]
async fn test_stop_closes_open_connections() -> Result<()> {
    let app = TestApp::new().await?;
    let port = free_port()?;
    use_port(&app, port).await;

    let mut server = RpcServer::default();
    server.start(app.sage.clone()).await?;

    // The client keeps this connection open for the next request.
    let client = client(&app, port).await?;
    client.get_version(GetVersion {}).await?;

    server.stop().await;
    assert!(client.get_version(GetVersion {}).await.is_err());

    Ok(())
}

#[tokio::test]
async fn test_a_server_that_stopped_is_not_running() -> Result<()> {
    let mut server = stopped_task(tokio::spawn(async { bail!("the listener failed") })).await;

    assert_eq!(
        server.status().await,
        RpcStatus {
            running: false,
            error: Some("the listener failed".to_string()),
        }
    );

    // Stopping clears the error.
    server.stop().await;
    assert_eq!(server.status().await, stopped());

    Ok(())
}

#[tokio::test]
async fn test_a_server_that_returned_or_panicked_is_not_running() -> Result<()> {
    let tasks = [
        tokio::spawn(async { Ok(()) }),
        tokio::spawn(async { panic!("the server panicked") }),
    ];

    for task in tasks {
        let status = stopped_task(task).await.status().await;
        assert!(!status.running);

        let error = status.error.expect("no error");
        assert!(
            error.starts_with("The RPC server stopped unexpectedly"),
            "{error}"
        );
    }

    Ok(())
}
