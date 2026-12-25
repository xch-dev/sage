use std::{path::PathBuf, sync::Arc};

use anyhow::Result;
use clap::Parser;
use sage::{Sage, run_vault_operations};
use sage_api_macro::impl_endpoints;
use sage_client::{Client, SageRpcError};
use sage_rpc::start_rpc;
use serde::{Deserialize, Serialize};
use tokio::sync::RwLock;

impl_endpoints! {
    #[derive(Debug, Parser)]
    #[clap(rename_all = "snake_case")]
    pub enum RpcCommand {
        Start,
        /// Generate OpenAPI specification to stdout or file
        GenerateOpenapi {
            /// Optional output file path (prints to stdout if not provided)
            #[clap(short, long)]
            output: Option<std::path::PathBuf>,
        },
        (repeat Endpoint { #[clap(value_parser = parse_with_serde::<sage_api::Endpoint>)] body: sage_api::Endpoint } ,)
    }

    impl RpcCommand {
        pub async fn handle(self) -> anyhow::Result<()> {
            match self {
                Self::Start => {
                    let mut sage = Sage::new(&sage_root()?, false);
                    let mut receiver = sage.initialize().await?;
                    sage.switch_wallet().await?;
                    tokio::spawn(async move { while let Some(_message) = receiver.recv().await {} });
                    let sage = Arc::new(RwLock::new(sage));
                    tokio::spawn(run_vault_operations(Arc::downgrade(&sage)));
                    start_rpc(sage).await
                },
                Self::GenerateOpenapi { output } => {
                    let openapi = sage_rpc::generate_openapi_spec();
                    let json = serde_json::to_string_pretty(&openapi)?;

                    if let Some(path) = output {
                        std::fs::write(path, json)?;
                    } else {
                        println!("{json}");
                    }
                    Ok(())
                },
                (repeat Self::Endpoint { body } => {
                    let client = Client::new()?;
                    handle(client.endpoint(body).await);
                    Ok(())
                } ,)
            }
        }
    }
}

fn sage_root() -> Result<PathBuf> {
    sage_config::sage_root().ok_or_else(|| anyhow::anyhow!("could not get Sage root directory"))
}

fn handle<T: Serialize>(result: Result<T, SageRpcError>) {
    match result {
        Ok(result) => println!(
            "{}",
            serde_json::to_string_pretty(&result).expect("could not serialize result")
        ),
        Err(SageRpcError::Api(_, message)) => eprintln!("{message}"),
        Err(error) => eprintln!("{error}"),
    }
}

fn parse_with_serde<T: for<'de> Deserialize<'de>>(s: &str) -> Result<T, String> {
    serde_json::from_str(s).map_err(|error| error.to_string())
}
