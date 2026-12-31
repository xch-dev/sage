//! The extension that sets Claude Desktop up to start Sage as an agent's server.

use std::io::{Cursor, Write};

use sage_config::SAGE_ROOT_ENV;
use sage_mcp::AGENT_TOKEN_ENV;
use serde_json::{Value, json};
use zip::{ZipWriter, write::SimpleFileOptions};

use crate::AgentLauncherCommand;

const ICON: &[u8] = include_bytes!("../icons/icon.png");

/// Packs the extension, which is only for this computer because it has the path to Sage in it.
pub fn desktop_extension(launcher: &AgentLauncherCommand) -> anyhow::Result<Vec<u8>> {
    let manifest = serde_json::to_vec_pretty(&manifest(launcher))?;
    let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
    for (name, contents) in [("manifest.json", manifest.as_slice()), ("icon.png", ICON)] {
        zip.start_file(name, SimpleFileOptions::default())?;
        zip.write_all(contents)?;
    }
    Ok(zip.finish()?.into_inner())
}

/// Claude Desktop asks for the token and keeps it, so that the file holds no secret.
fn manifest(launcher: &AgentLauncherCommand) -> Value {
    let mut env = json!({ AGENT_TOKEN_ENV: "${user_config.token}" });
    if let Some(root) = &launcher.root {
        env[SAGE_ROOT_ENV] = json!(root);
    }
    json!({
        "manifest_version": "0.3",
        "name": "sage",
        "display_name": "Sage",
        "version": env!("CARGO_PKG_VERSION"),
        "description": "Use your Sage wallet for Chia. You choose what it can do, and approve each send, signature and offer in Sage.",
        "author": { "name": "Rigid Network" },
        "homepage": "https://github.com/xch-dev/sage",
        "documentation": "https://github.com/xch-dev/sage/blob/main/docs/agents.md",
        "icon": "icon.png",
        "server": {
            "type": "binary",
            "entry_point": launcher.command,
            "mcp_config": { "command": launcher.command, "args": launcher.args, "env": env },
        },
        "tools_generated": true,
        "user_config": {
            "token": {
                "type": "string",
                "title": "Agent token",
                "description": "Sage shows it when you add an agent or rotate its token, in Settings → Connected Apps.",
                "sensitive": true,
                "required": true,
            },
        },
        "compatibility": { "platforms": ["darwin", "win32"] },
    })
}

#[cfg(test)]
mod tests {
    use std::io::Read;

    use zip::ZipArchive;

    use super::*;

    fn launcher(root: Option<&str>) -> AgentLauncherCommand {
        AgentLauncherCommand {
            command: r"C:\Program Files\Sage\sage-tauri.exe".to_string(),
            args: vec!["--mcp".to_string()],
            root: root.map(str::to_string),
        }
    }

    fn unpack(extension: Vec<u8>, name: &str) -> Vec<u8> {
        let mut zip = ZipArchive::new(Cursor::new(extension)).unwrap();
        let mut contents = Vec::new();
        let mut file = zip.by_name(name).unwrap();
        file.read_to_end(&mut contents).unwrap();
        contents
    }

    #[test]
    fn the_extension_starts_this_sage_and_asks_for_the_token() {
        let extension = desktop_extension(&launcher(None)).unwrap();
        let manifest = unpack(extension.clone(), "manifest.json");
        let manifest: Value = serde_json::from_slice(&manifest).unwrap();
        let sage = r"C:\Program Files\Sage\sage-tauri.exe";
        assert_eq!(
            manifest["server"],
            json!({
                "type": "binary",
                "entry_point": sage,
                "mcp_config": {
                    "command": sage,
                    "args": ["--mcp"],
                    "env": { "SAGE_AGENT_TOKEN": "${user_config.token}" },
                },
            })
        );
        assert_eq!(manifest["manifest_version"], "0.3");
        let platforms = &manifest["compatibility"]["platforms"];
        assert_eq!(platforms, &json!(["darwin", "win32"]));
        let token = &manifest["user_config"]["token"];
        assert_eq!(token["sensitive"], true);
        assert_eq!(token["required"], true);
        let icon = manifest["icon"].as_str().unwrap();
        assert_eq!(unpack(extension, icon), ICON);
    }

    #[test]
    fn the_extension_keeps_a_custom_data_directory() {
        let extension = desktop_extension(&launcher(Some("/data"))).unwrap();
        let manifest = unpack(extension, "manifest.json");
        let manifest: Value = serde_json::from_slice(&manifest).unwrap();
        assert_eq!(
            manifest["server"]["mcp_config"]["env"]["SAGE_ROOT"],
            "/data"
        );
    }
}
