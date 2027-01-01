use std::{
    io,
    path::{Path, PathBuf},
};

#[cfg(unix)]
use std::{
    fs,
    os::unix::{
        fs::{FileTypeExt, PermissionsExt},
        net::{SocketAddr, UnixListener as StdUnixListener, UnixStream as StdUnixStream},
    },
};

#[cfg(windows)]
use std::{fs, mem, time::Duration};

use anyhow::{Error, anyhow};
#[cfg(windows)]
use sha2::{Digest, Sha256};
#[cfg(unix)]
use tokio::net::{UnixListener, UnixStream};
#[cfg(windows)]
use tokio::{
    net::windows::named_pipe::{
        ClientOptions, NamedPipeClient, NamedPipeServer, PipeMode, ServerOptions,
    },
    time::sleep,
};

#[cfg(unix)]
pub(crate) type ServerStream = UnixStream;
#[cfg(windows)]
pub(crate) type ServerStream = NamedPipeServer;
#[cfg(unix)]
pub(crate) type ClientStream = UnixStream;
#[cfg(windows)]
pub(crate) type ClientStream = NamedPipeClient;

#[cfg(windows)]
const ERROR_PIPE_BUSY: i32 = 231;

#[cfg(unix)]
const PATH_TOO_LONG: &str = "The path of Sage's data directory is too long for clients that start \
    Sage. Set SAGE_ROOT to a shorter one, or use a client that connects over HTTP.";
#[cfg(unix)]
const NO_SOCKETS: &str = "The drive that Sage's data directory is on doesn't work with clients that \
    start Sage, because it can't hold sockets. Set SAGE_ROOT to a directory on another drive, or \
    use a client that connects over HTTP.";

/// Where the launcher finds the Sage that uses a data directory.
#[derive(Debug, Clone)]
pub struct LauncherEndpoint(PathBuf);

impl LauncherEndpoint {
    pub(crate) fn bind_error(&self, err: io::Error) -> anyhow::Error {
        let path = self.0.display();
        match err.kind() {
            io::ErrorKind::AddrInUse => anyhow!(
                "Another copy of Sage is using the same data directory. Close it and try again."
            ),
            io::ErrorKind::AlreadyExists => {
                anyhow!("Sage needs {path} for agents, but something else is there. Move it away.")
            }
            // Windows says this about a pipe that another program already has.
            io::ErrorKind::PermissionDenied if cfg!(windows) => anyhow!(
                "Another copy of Sage, or another program, is already listening for agents of this \
                 data directory. Close it and try again."
            ),
            _ => Error::new(err).context(format!("The agent server couldn't use {path}")),
        }
    }

    /// Only the user can write to the directory, so nobody else can take the socket's place.
    #[cfg(unix)]
    pub fn new(root: &Path) -> Self {
        Self(root.join("agents.sock"))
    }

    #[cfg(windows)]
    pub fn new(root: &Path) -> Self {
        let root = fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
        let id = hex::encode(Sha256::digest(root.to_string_lossy().as_bytes()));
        Self(PathBuf::from(format!(r"\\.\pipe\sage-agents-{id}")))
    }

    /// Why no launcher can connect here, whether or not Sage is running.
    #[cfg(unix)]
    pub fn problem(&self) -> Option<&'static str> {
        // Unix limits the path to about 100 bytes.
        if SocketAddr::from_pathname(&self.0).is_err() {
            return Some(PATH_TOO_LONG);
        }
        // Only trying shows whether the drive can hold one.
        let probe = self.0.with_extension("tmp");
        match StdUnixListener::bind(&probe) {
            Ok(_) => {
                let _ = fs::remove_file(&probe);
                None
            }
            Err(err) => no_sockets_here(&err).then_some(NO_SOCKETS),
        }
    }

    #[cfg(windows)]
    pub fn problem(&self) -> Option<&'static str> {
        None
    }

    #[cfg(unix)]
    #[allow(clippy::unused_async)] // Waits on Windows
    pub(crate) async fn connect(&self) -> io::Result<ClientStream> {
        UnixStream::connect(&self.0).await
    }

    /// Waits while every instance of the pipe is taken, so the caller has to limit the time.
    #[cfg(windows)]
    pub(crate) async fn connect(&self) -> io::Result<ClientStream> {
        loop {
            match ClientOptions::new().open(&self.0) {
                Err(err) if err.raw_os_error() == Some(ERROR_PIPE_BUSY) => {
                    sleep(Duration::from_millis(50)).await;
                }
                result => return result,
            }
        }
    }
}

#[cfg(unix)]
#[derive(Debug)]
pub(crate) struct LauncherListener {
    socket: UnixListener,
    path: PathBuf,
}

#[cfg(unix)]
impl LauncherListener {
    pub(crate) fn bind(endpoint: &LauncherEndpoint) -> io::Result<Self> {
        let path = endpoint.0.clone();
        remove_stale_socket(&path)?;
        let socket = UnixListener::bind(&path)?;
        let listener = Self { socket, path };
        fs::set_permissions(&listener.path, fs::Permissions::from_mode(0o600))?;
        Ok(listener)
    }

    pub(crate) async fn accept(&mut self) -> io::Result<ServerStream> {
        Ok(self.socket.accept().await?.0)
    }
}

#[cfg(unix)]
impl Drop for LauncherListener {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

/// Whether the file system can't hold sockets, such as exFAT on a USB drive.
pub(crate) fn no_sockets_here(err: &io::Error) -> bool {
    // ENOTSUP and EOPNOTSUPP on macOS. Linux has one number for both, or says EPERM.
    let codes: &[i32] = if cfg!(target_os = "macos") {
        &[45, 102]
    } else if cfg!(target_os = "linux") {
        &[95, 1]
    } else {
        &[]
    };
    err.raw_os_error().is_some_and(|code| codes.contains(&code))
}

/// A Sage that crashed leaves its socket behind, which nothing listens on.
#[cfg(unix)]
fn remove_stale_socket(path: &Path) -> io::Result<()> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.file_type().is_socket() => {}
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(()),
        Ok(_) => return Err(io::ErrorKind::AlreadyExists.into()),
        Err(err) => return Err(err),
    }
    match StdUnixStream::connect(path) {
        Err(err) if err.kind() == io::ErrorKind::ConnectionRefused => fs::remove_file(path),
        Err(err) => Err(err),
        Ok(_) => Err(io::ErrorKind::AddrInUse.into()),
    }
}

#[cfg(windows)]
#[derive(Debug)]
pub(crate) struct LauncherListener {
    next: NamedPipeServer,
    name: PathBuf,
}

#[cfg(windows)]
impl LauncherListener {
    pub(crate) fn bind(endpoint: &LauncherEndpoint) -> io::Result<Self> {
        let name = endpoint.0.clone();
        // Fails if another program already has the name.
        let next = pipe_options().first_pipe_instance(true).create(&name)?;
        Ok(Self { next, name })
    }

    pub(crate) async fn accept(&mut self) -> io::Result<ServerStream> {
        self.next.connect().await?;
        let next = pipe_options().create(&self.name)?;
        Ok(mem::replace(&mut self.next, next))
    }
}

#[cfg(windows)]
fn pipe_options() -> ServerOptions {
    let mut options = ServerOptions::new();
    options
        .pipe_mode(PipeMode::Byte)
        .reject_remote_clients(true);
    options
}

#[cfg(all(test, unix))]
mod tests {
    use tempfile::tempdir;

    use super::*;

    #[tokio::test]
    async fn only_the_user_can_open_the_socket_and_it_goes_away() {
        let dir = tempdir().unwrap();
        let endpoint = LauncherEndpoint::new(dir.path());
        let listener = LauncherListener::bind(&endpoint).unwrap();

        let mode = fs::metadata(&endpoint.0).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);

        drop(listener);
        assert!(!endpoint.0.exists());
    }

    #[tokio::test]
    async fn a_socket_left_by_a_crash_is_replaced() {
        let dir = tempdir().unwrap();
        let endpoint = LauncherEndpoint::new(dir.path());
        drop(UnixListener::bind(&endpoint.0).unwrap());
        assert!(endpoint.0.exists());

        let _listener = LauncherListener::bind(&endpoint).unwrap();
        endpoint.connect().await.unwrap();
    }

    #[tokio::test]
    async fn a_socket_in_use_is_left_alone() {
        let dir = tempdir().unwrap();
        let endpoint = LauncherEndpoint::new(dir.path());
        let _listener = LauncherListener::bind(&endpoint).unwrap();

        let error = LauncherListener::bind(&endpoint).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::AddrInUse);
        endpoint.connect().await.unwrap();
    }

    #[tokio::test]
    async fn a_file_in_the_way_is_kept() {
        let dir = tempdir().unwrap();
        let endpoint = LauncherEndpoint::new(dir.path());
        fs::write(&endpoint.0, "mine").unwrap();

        LauncherListener::bind(&endpoint).unwrap_err();
        assert_eq!(fs::read_to_string(&endpoint.0).unwrap(), "mine");
    }

    #[test]
    fn only_a_file_system_without_sockets_is_let_through() {
        // The others are EACCES and EADDRINUSE.
        let (unsupported, others) = if cfg!(target_os = "macos") {
            ([45, 102], [13, 48])
        } else {
            ([95, 1], [13, 98])
        };
        let check = |code| no_sockets_here(&io::Error::from_raw_os_error(code));
        assert!(unsupported.into_iter().all(check));
        assert!(!others.into_iter().any(check));
    }

    #[test]
    fn a_long_path_is_not_supported() {
        let long = LauncherEndpoint::new(Path::new(&"/long".repeat(40)));
        assert_eq!(long.problem(), Some(PATH_TOO_LONG));
    }

    #[test]
    fn checking_for_problems_leaves_nothing_behind() {
        let dir = tempdir().unwrap();
        assert_eq!(LauncherEndpoint::new(dir.path()).problem(), None);
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
    }
}

#[cfg(all(test, windows))]
mod windows_tests {
    use tempfile::tempdir;

    use super::*;

    #[tokio::test]
    async fn a_pipe_in_use_is_left_alone() {
        let dir = tempdir().unwrap();
        let endpoint = LauncherEndpoint::new(dir.path());
        let _listener = LauncherListener::bind(&endpoint).unwrap();

        let error = LauncherListener::bind(&endpoint).unwrap_err();
        let message = endpoint.bind_error(error).to_string();
        assert!(message.contains("Another copy of Sage"), "{message}");
        endpoint.connect().await.unwrap();
    }
}
