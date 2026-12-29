use std::{fs, sync::Arc, time::Duration};

use crate::{
    app_state::{self, AppState, Initialized, RpcServerState},
    error::{Error, Result},
};
use reqwest::StatusCode;
use sage::run_vault_operations;
use sage_api::{wallet_connect::*, *};
use sage_api_macro::impl_endpoints_tauri;
#[cfg(not(mobile))]
use sage_apps::ensure_initial_sandbox_run;
use sage_config::{NetworkConfig, RpcAccess, Wallet, WalletDefaults};
use serde::{Deserialize, Serialize};
use specta::{Type, specta};
use tauri::{AppHandle, State, command};
use tokio::time::sleep;
use tracing::error;

#[command]
#[specta]
pub async fn initialize(
    app_handle: AppHandle,
    state: State<'_, AppState>,
    initialized: State<'_, Initialized>,
    rpc_server: State<'_, RpcServerState>,
) -> Result<()> {
    let mut initialized = initialized.0.lock().await;

    // This runs again whenever the webview reloads. Initialization is never retried, since the app
    // can't be used safely if it failed partway, so the original outcome is reported instead.
    if let Some(result) = initialized.as_ref() {
        return result.clone();
    }

    let mut sage = state.write().await;
    let result = app_state::initialize(app_handle.clone(), &mut sage)
        .await
        .map_err(Into::into);
    drop(sage);

    *initialized = Some(result.clone());
    result?;

    let app_state = (*state).clone();

    tokio::spawn(async move {
        loop {
            sleep(Duration::from_secs(3)).await;

            let app_state = app_state.read().await;

            if let Err(error) = app_state.save_peers().await {
                error!("Error while saving peers: {error:?}");
            }

            drop(app_state);
        }
    });

    tokio::spawn(run_vault_operations(Arc::downgrade(&*state)));

    if state.read().await.config.rpc.enabled {
        // The app is usable without the RPC server, so a failure to start it is only logged, and
        // the settings show it instead of the server as running.
        let _ = rpc_server.0.lock().await.start((*state).clone()).await;
    }

    #[cfg(not(mobile))]
    crate::agents::start_agent_server_if_enabled(app_handle.clone()).await;

    Ok(())
}

/// Exits the app. This is used when initialization fails, since Sage can't continue safely.
#[command]
#[specta]
#[allow(clippy::needless_pass_by_value)] // Tauri commands can't take the handle by reference
pub fn quit(app_handle: AppHandle) {
    app_handle.exit(0);
}

impl_endpoints_tauri! {
    (repeat
        #[command]
        #[specta]
        pub async fn endpoint(state: State<'_, AppState>, req: Endpoint) -> Result<EndpointResponse> {
            #[allow(unused_mut)]
            let mut sage = state.read_or_write().await;
            sage.check_wallet_support(endpoint_string).await?;
            Ok(sage.endpoint(req) maybe_await?)
        }
    )
}

#[command]
#[specta]
pub async fn validate_address(state: State<'_, AppState>, address: String) -> Result<bool> {
    Ok(state.read().await.is_valid_address(&address))
}

#[command]
#[specta]
pub async fn network_config(state: State<'_, AppState>) -> Result<NetworkConfig> {
    Ok(state.read().await.config.network.clone())
}

#[command]
#[specta]
pub async fn wallet_config(state: State<'_, AppState>, fingerprint: u32) -> Result<Option<Wallet>> {
    Ok(state.read().await.wallet_entry(fingerprint).cloned())
}

#[command]
#[specta]
pub async fn default_wallet_config(state: State<'_, AppState>) -> Result<WalletDefaults> {
    Ok(state.read().await.wallet_config.defaults)
}

#[command]
#[specta]
pub async fn get_rpc_status(rpc_server: State<'_, RpcServerState>) -> Result<RpcStatus> {
    Ok(rpc_server.0.lock().await.status().await)
}

#[command]
#[specta]
pub async fn start_rpc_server(
    state: State<'_, AppState>,
    rpc_server: State<'_, RpcServerState>,
) -> Result<()> {
    rpc_server
        .0
        .lock()
        .await
        .start((*state).clone())
        .await
        .map_err(|error| Error::internal(format!("{error:#}")))
}

#[command]
#[specta]
pub async fn stop_rpc_server(rpc_server: State<'_, RpcServerState>) -> Result<()> {
    rpc_server.0.lock().await.stop().await;
    Ok(())
}

#[command]
#[specta]
pub async fn get_rpc_run_on_startup(state: State<'_, AppState>) -> Result<bool> {
    Ok(state.read().await.config.rpc.enabled)
}

#[command]
#[specta]
pub async fn set_rpc_run_on_startup(
    state: State<'_, AppState>,
    run_on_startup: bool,
) -> Result<()> {
    let mut sage = state.write().await;
    sage.config.rpc.enabled = run_on_startup;
    sage.save_config()?;
    Ok(())
}

#[command]
#[specta]
pub async fn get_rpc_port(state: State<'_, AppState>) -> Result<u16> {
    Ok(state.read().await.config.rpc.port)
}

#[command]
#[specta]
pub async fn set_rpc_port(state: State<'_, AppState>, port: u16) -> Result<()> {
    state.write().await.set_rpc_port(port)?;
    Ok(())
}

#[command]
#[specta]
pub async fn get_rpc_access(state: State<'_, AppState>) -> Result<RpcAccess> {
    Ok(state.read().await.config.rpc.access)
}

#[command]
#[specta]
pub async fn set_rpc_access(state: State<'_, AppState>, access: RpcAccess) -> Result<()> {
    state.write().await.set_rpc_access(access)?;
    Ok(())
}

#[command]
#[specta]
pub async fn get_log_level(state: State<'_, AppState>) -> Result<String> {
    Ok(state.read().await.config.global.log_level.clone())
}

#[command]
#[specta]
pub async fn set_log_level(state: State<'_, AppState>, level: String) -> Result<()> {
    state.write().await.set_log_level(&level)?;
    Ok(())
}

#[command]
#[specta]
pub async fn switch_wallet(app_handle: AppHandle, state: State<'_, AppState>) -> Result<()> {
    {
        state.write().await.switch_wallet().await?;
    }

    #[cfg(not(mobile))]
    {
        if let Err(err) = ensure_initial_sandbox_run(app_handle).await {
            eprintln!("failed to start initial sandbox run: {err}");
        }
    }

    #[cfg(mobile)]
    {
        let _ = app_handle;
    }

    Ok(())
}

#[command]
#[specta]
pub async fn move_key(state: State<'_, AppState>, fingerprint: u32, index: u32) -> Result<()> {
    Ok(state.write().await.move_key(fingerprint, index)?)
}

#[command]
#[specta]
pub async fn download_cni_offercode(code: String) -> Result<String> {
    #[derive(Serialize)]
    struct Request {
        code: String,
    }

    #[derive(Deserialize)]
    struct Response {
        offer: String,
    }

    let response = reqwest::Client::new()
        .post("https://offercodes.chia.net/download_offer")
        .json(&Request { code: code.clone() })
        .send()
        .await?;

    if response.status() != StatusCode::OK {
        return Err(crate::error::Error {
            kind: ErrorKind::Nfc,
            reason: format!(
                "Invalid offer code {code}: Server responded with code {}",
                response.status()
            ),
            handle_error_code: None,
            recipients: None,
        });
    }

    let response = response.json::<Response>().await?.offer;

    Ok(response)
}

#[derive(Serialize, Type)]
pub struct LogFile {
    name: String,
    text: String,
}

#[command]
#[specta]
pub async fn get_logs(state: State<'_, AppState>) -> Result<Vec<LogFile>> {
    let state = state.read().await;
    let files = fs::read_dir(state.path.join("log"))?;

    let mut log_files = Vec::new();

    for file in files {
        let file = file?;

        let name = file.file_name().to_string_lossy().to_string();

        if !name.starts_with("app.log") {
            continue;
        }

        let text = fs::read_to_string(file.path())?;

        log_files.push(LogFile { name, text });
    }

    Ok(log_files)
}
