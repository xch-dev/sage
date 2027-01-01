use std::{
    env,
    path::{Path, PathBuf},
    process::ExitCode,
};

use anyhow::{Context, bail};
use sage_config::{SAGE_ROOT_ENV, sage_root, sage_root_override};
use sage_mcp::AGENT_TOKEN_ENV;
use serde::{Deserialize, Serialize};
use specta::Type;
use tokio::runtime::Builder;

pub const AGENT_LAUNCHER_FLAG: &str = "--mcp";

/// How an MCP client starts Sage as an agent's server.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct AgentLauncherCommand {
    pub command: String,
    pub args: Vec<String>,
    /// The data directory, when it isn't the default one.
    pub root: Option<String>,
}

/// An `AppImage`'s file, and where it's unpacked while it runs.
#[derive(Debug)]
pub struct AppImage {
    pub file: PathBuf,
    pub unpacked: PathBuf,
}

/// What Sage was started from, which decides how to start it again.
#[derive(Debug, Default)]
pub struct Installation {
    pub executable: PathBuf,
    pub appimage: Option<AppImage>,
    pub flatpak_id: Option<String>,
    pub root: Option<PathBuf>,
}

impl Installation {
    pub fn current(appimage: Option<AppImage>) -> anyhow::Result<Self> {
        Ok(Self {
            executable: env::current_exe().context("Sage couldn't find its own program")?,
            appimage,
            flatpak_id: env::var("FLATPAK_ID").ok(),
            root: custom_root(),
        })
    }

    pub fn launcher(self) -> anyhow::Result<AgentLauncherCommand> {
        let root = self.root.as_deref().map(utf8).transpose()?;
        // Another app that started Sage may have left its own variables, and mustn't get the token.
        let in_flatpak = self.executable.starts_with("/app");
        if let Some(id) = self.flatpak_id.filter(|_| in_flatpak) {
            return Ok(AgentLauncherCommand {
                command: "flatpak".to_string(),
                args: vec!["run".to_string(), id, AGENT_LAUNCHER_FLAG.to_string()],
                root,
            });
        }

        // macOS runs a downloaded app from a temporary place until it's moved.
        let translocated = |part| part == "AppTranslocation";
        if self.executable.iter().any(translocated) {
            bail!("Move Sage to your Applications folder and open it from there first.");
        }

        let appimage = self.appimage.filter(|appimage| {
            let unpacked = appimage.unpacked.canonicalize();
            let unpacked = unpacked.as_ref().unwrap_or(&appimage.unpacked);
            self.executable.starts_with(unpacked)
        });

        // Linux adds this to the path once an update has replaced the running program.
        if appimage.is_none() && self.executable.to_string_lossy().ends_with(" (deleted)") {
            bail!("Sage was updated. Restart it first.");
        }

        Ok(AgentLauncherCommand {
            // An AppImage is unpacked somewhere else each time.
            command: utf8(
                appimage
                    .as_ref()
                    .map_or(&self.executable, |appimage| &appimage.file),
            )?,
            args: vec![AGENT_LAUNCHER_FLAG.to_string()],
            root,
        })
    }
}

/// The data directory if a client might not find it, as clients pass on few variables.
fn custom_root() -> Option<PathBuf> {
    let moved = cfg!(target_os = "linux")
        && env::var_os("FLATPAK_ID").is_none()
        && env::var_os("XDG_DATA_HOME").is_some();
    sage_root_override().or_else(|| moved.then(sage_root).flatten())
}

fn utf8(path: &Path) -> anyhow::Result<String> {
    let path = path.to_str();
    Ok(path
        .context("Sage is in a folder whose name can't be written as text.")?
        .to_string())
}

/// Runs `sage --mcp`, which never opens a window or a wallet.
pub fn run_agent_launcher() -> ExitCode {
    let result = run();
    if let Err(err) = &result {
        // MCP clients show this in their logs. Stdout is only for MCP messages.
        eprintln!("{err:#}");
    }
    if result.is_ok() {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

fn run() -> anyhow::Result<()> {
    let root = sage_root()
        .with_context(|| format!("Sage's data directory wasn't found. Set {SAGE_ROOT_ENV}."))?;
    let token = env::var(AGENT_TOKEN_ENV).ok();
    let version = env!("CARGO_PKG_VERSION").to_string();

    let runtime = Builder::new_current_thread().enable_all().build()?;
    let launcher = sage_mcp::run_agent_launcher(&root, token.as_deref(), version);
    let result = runtime.block_on(launcher);
    // A read of stdin can't be cancelled, so don't wait for it.
    runtime.shutdown_background();
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    fn installed(executable: &str) -> Installation {
        Installation {
            executable: executable.into(),
            ..Installation::default()
        }
    }

    fn appimage(unpacked: &str) -> AppImage {
        AppImage {
            file: "/home/me/Sage.AppImage".into(),
            unpacked: unpacked.into(),
        }
    }

    #[test]
    fn an_installed_sage_is_started_directly() {
        let launcher = installed("/usr/bin/sage-tauri").launcher().unwrap();
        assert_eq!(
            launcher,
            AgentLauncherCommand {
                command: "/usr/bin/sage-tauri".to_string(),
                args: vec!["--mcp".to_string()],
                root: None,
            }
        );
    }

    #[test]
    fn an_appimage_is_started_from_its_file() {
        let launcher = Installation {
            appimage: Some(appimage("/tmp/.mount_Sage")),
            root: Some("/data".into()),
            ..installed("/tmp/.mount_Sage/usr/bin/sage-tauri")
        }
        .launcher()
        .unwrap();
        assert_eq!(launcher.command, "/home/me/Sage.AppImage");
        assert_eq!(launcher.root.as_deref(), Some("/data"));
    }

    #[test]
    fn a_flatpak_is_started_with_flatpak() {
        let launcher = Installation {
            flatpak_id: Some("com.rigidnetwork.sage".to_string()),
            ..installed("/app/bin/sage-tauri")
        }
        .launcher()
        .unwrap();
        assert_eq!(launcher.command, "flatpak");
        assert_eq!(launcher.args, ["run", "com.rigidnetwork.sage", "--mcp"]);
    }

    #[test]
    fn variables_of_another_app_are_ignored() {
        let launcher = Installation {
            appimage: Some(appimage("/tmp/.mount_Editor")),
            flatpak_id: Some("com.example.editor".to_string()),
            ..installed("/usr/bin/sage-tauri")
        }
        .launcher()
        .unwrap();
        assert_eq!(launcher.command, "/usr/bin/sage-tauri");
        assert_eq!(launcher.args, ["--mcp"]);
    }

    #[test]
    fn a_replaced_program_is_refused() {
        let sage = installed("/usr/bin/sage-tauri (deleted)");
        let error = sage.launcher().unwrap_err().to_string();
        assert!(error.contains("Restart"), "{error}");
    }

    #[test]
    fn a_temporary_macos_path_is_refused() {
        let sage = installed(
            "/private/var/folders/x/AppTranslocation/ID/d/Sage.app/Contents/MacOS/sage-tauri",
        );
        let error = sage.launcher().unwrap_err().to_string();
        assert!(error.contains("Applications"), "{error}");
    }
}
