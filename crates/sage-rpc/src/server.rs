use std::{
    net::{SocketAddr, TcpListener},
    sync::Arc,
};

use anyhow::{Context, Result, anyhow};
use axum_server::{
    Handle,
    tls_rustls::{self, RustlsConfig},
};
use sage::Sage;
use sage_api::RpcStatus;
use tokio::{sync::RwLock, task::JoinHandle};
use tracing::{error, info};

use crate::{make_router, rustls_config::load_rustls_config};

/// An RPC server that has bound its port, but isn't serving requests yet.
#[derive(Debug)]
pub struct RpcListener {
    sage: Arc<RwLock<Sage>>,
    listener: TcpListener,
    config: RustlsConfig,
}

/// Loads the RPC server's certificate and binds its port, so that a port that's already in use is
/// reported to the caller, rather than ending a spawned task that nothing waits on.
pub async fn bind_rpc(sage: Arc<RwLock<Sage>>) -> Result<RpcListener> {
    let app = sage.read().await;

    let addr: SocketAddr = ([127, 0, 0, 1], app.config.rpc.port).into();
    let ssl_dir = app.path.join("ssl");

    let config = load_rustls_config(
        ssl_dir
            .join("wallet.crt")
            .to_str()
            .context("The certificate path isn't valid UTF-8")?,
        ssl_dir
            .join("wallet.key")
            .to_str()
            .context("The key path isn't valid UTF-8")?,
    )?;

    drop(app);

    let listener = TcpListener::bind(addr)
        .with_context(|| format!("The RPC server couldn't listen on port {}", addr.port()))?;

    info!("RPC server is listening at {addr}");

    Ok(RpcListener {
        sage,
        listener,
        config: RustlsConfig::from_config(Arc::new(config)),
    })
}

impl RpcListener {
    /// Serves requests until the server fails.
    pub async fn serve(self) -> Result<()> {
        self.serve_with_handle(Handle::new()).await
    }

    /// Serves requests until the server fails or `handle` shuts it down, which also closes the
    /// connections it has open.
    pub async fn serve_with_handle(self, handle: Handle) -> Result<()> {
        let router = make_router(self.sage);

        tls_rustls::from_tcp_rustls(self.listener, self.config)
            .handle(handle)
            .serve(router.into_make_service())
            .await?;

        Ok(())
    }
}

/// The RPC server run by the app, which can be started and stopped from the settings.
#[derive(Debug, Default)]
pub struct RpcServer {
    pub(crate) task: Option<JoinHandle<Result<()>>>,
    pub(crate) handle: Handle,
    pub(crate) error: Option<String>,
}

impl RpcServer {
    /// Starts the server on the configured port, stopping it first if it's already running, so
    /// that a changed port takes effect. Returns an error if the server couldn't be started, such
    /// as when the port is already in use.
    pub async fn start(&mut self, sage: Arc<RwLock<Sage>>) -> Result<()> {
        self.stop().await;

        match bind_rpc(sage).await {
            Ok(listener) => {
                self.handle = Handle::new();
                self.task = Some(tokio::spawn(
                    listener.serve_with_handle(self.handle.clone()),
                ));
                Ok(())
            }
            Err(error) => {
                error!("Couldn't start the RPC server: {error:#}");
                self.error = Some(format!("{error:#}"));
                Err(error)
            }
        }
    }

    /// Stops the server and closes its open connections, so clients can't keep using it, and waits
    /// until it has released its port.
    pub async fn stop(&mut self) {
        if let Some(task) = self.task.take() {
            self.handle.shutdown();
            task.abort();
            let _ = task.await;
        }

        self.error = None;
    }

    /// Whether the server is running. A server that has stopped on its own isn't, and its error is
    /// kept for [`RpcServer::error`].
    pub async fn is_running(&mut self) -> bool {
        if let Some(task) = self.task.take_if(|task| task.is_finished()) {
            let error = match task.await {
                Ok(Ok(())) => anyhow!("The RPC server stopped unexpectedly"),
                Ok(Err(error)) => error,
                Err(error) => anyhow!("The RPC server stopped unexpectedly: {error}"),
            };

            error!("{error:#}");
            self.error = Some(format!("{error:#}"));
        }

        self.task.is_some()
    }

    /// Why the server last failed to start, or stopped on its own, if it did.
    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    pub async fn status(&mut self) -> RpcStatus {
        RpcStatus {
            running: self.is_running().await,
            error: self.error.clone(),
        }
    }
}
