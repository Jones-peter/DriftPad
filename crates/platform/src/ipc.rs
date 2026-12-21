//! Cross-OS authenticated local IPC transport (Windows Named Pipes, Unix Domain Sockets).

use std::io;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::task::{Context, Poll};

use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader, ReadBuf};

/// Maximum allowed single IPC JSON line length (64 KiB).
pub const MAX_IPC_LINE_BYTES: usize = 64 * 1024;

/// Configuration for the local authenticated Daemon <-> UI/CLI IPC endpoint.
#[derive(Debug, Clone)]
pub struct IpcEndpointConfig {
    /// OS-specific pipe name (Windows) or socket path (Unix).
    pub address: String,
    /// Path to the user-readable bearer token file.
    pub token_path: PathBuf,
}

impl IpcEndpointConfig {
    /// Returns the default user-scoped IPC endpoint configuration.
    #[must_use]
    pub fn default_for_user() -> Self {
        let base_dir = default_data_dir();
        let token_path = base_dir.join("ipc.token");
        #[cfg(target_os = "windows")]
        let address = r"\\.\pipe\driftpad-ipc-v1".to_owned();
        #[cfg(not(target_os = "windows"))]
        let address = base_dir
            .join("driftpad.sock")
            .to_string_lossy()
            .into_owned();
        Self {
            address,
            token_path,
        }
    }

    /// Creates an isolated IPC configuration for tests using a unique endpoint name inside `dir`.
    #[must_use]
    pub fn for_test(dir: &Path, unique_name: &str) -> Self {
        let token_path = dir.join("ipc.token");
        #[cfg(target_os = "windows")]
        let address = format!(r"\\.\pipe\driftpad-test-{unique_name}");
        #[cfg(not(target_os = "windows"))]
        let address = dir
            .join(format!("{unique_name}.sock"))
            .to_string_lossy()
            .into_owned();
        Self {
            address,
            token_path,
        }
    }

    /// Loads or creates a 32-byte hex session bearer token file.
    ///
    /// # Errors
    /// Returns `io::Error` if the token directory or file cannot be read or written.
    pub fn load_or_create_token(&self) -> io::Result<String> {
        if self.token_path.exists() {
            let token = std::fs::read_to_string(&self.token_path)?;
            let trimmed = token.trim();
            if !trimmed.is_empty() {
                return Ok(trimmed.to_owned());
            }
        }
        if let Some(parent) = self.token_path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let seed = format!(
            "{:?}-{:?}-{}",
            std::process::id(),
            std::time::SystemTime::now(),
            self.address
        );
        let token = blake3::hash(seed.as_bytes()).to_hex().to_string();
        std::fs::write(&self.token_path, &token)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let perms = std::fs::Permissions::from_mode(0o600);
            std::fs::set_permissions(&self.token_path, perms)?;
        }
        Ok(token)
    }

    /// Reads the existing bearer token without creating one.
    ///
    /// # Errors
    /// Returns `io::Error` if the token file does not exist or cannot be read.
    pub fn read_token(&self) -> io::Result<String> {
        Ok(std::fs::read_to_string(&self.token_path)?.trim().to_owned())
    }
}

/// Returns the user-local Driftpad data directory.
#[must_use]
pub fn default_data_dir() -> PathBuf {
    dirs::data_local_dir()
        .unwrap_or_else(std::env::temp_dir)
        .join("driftpad")
}

/// Connected local IPC byte stream abstracting Windows Named Pipes and Unix Domain Sockets.
pub struct LocalIpcStream {
    #[cfg(target_os = "windows")]
    inner: WinPipeStream,
    #[cfg(unix)]
    inner: tokio::net::UnixStream,
}

#[cfg(target_os = "windows")]
enum WinPipeStream {
    Server(tokio::net::windows::named_pipe::NamedPipeServer),
    Client(tokio::net::windows::named_pipe::NamedPipeClient),
}

impl core::fmt::Debug for LocalIpcStream {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("LocalIpcStream").finish()
    }
}

impl AsyncRead for LocalIpcStream {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        #[cfg(target_os = "windows")]
        match &mut self.inner {
            WinPipeStream::Server(s) => Pin::new(s).poll_read(cx, buf),
            WinPipeStream::Client(c) => Pin::new(c).poll_read(cx, buf),
        }
        #[cfg(unix)]
        Pin::new(&mut self.inner).poll_read(cx, buf)
    }
}

impl AsyncWrite for LocalIpcStream {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        #[cfg(target_os = "windows")]
        match &mut self.inner {
            WinPipeStream::Server(s) => Pin::new(s).poll_write(cx, buf),
            WinPipeStream::Client(c) => Pin::new(c).poll_write(cx, buf),
        }
        #[cfg(unix)]
        Pin::new(&mut self.inner).poll_write(cx, buf)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        #[cfg(target_os = "windows")]
        match &mut self.inner {
            WinPipeStream::Server(s) => Pin::new(s).poll_flush(cx),
            WinPipeStream::Client(c) => Pin::new(c).poll_flush(cx),
        }
        #[cfg(unix)]
        Pin::new(&mut self.inner).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        #[cfg(target_os = "windows")]
        match &mut self.inner {
            WinPipeStream::Server(s) => Pin::new(s).poll_shutdown(cx),
            WinPipeStream::Client(c) => Pin::new(c).poll_shutdown(cx),
        }
        #[cfg(unix)]
        Pin::new(&mut self.inner).poll_shutdown(cx)
    }
}

/// Local IPC listener bound to a user-scoped Named Pipe (Windows) or Unix Domain Socket (Unix).
pub struct LocalIpcListener {
    address: String,
    #[cfg(target_os = "windows")]
    next_server: tokio::net::windows::named_pipe::NamedPipeServer,
    #[cfg(unix)]
    listener: tokio::net::UnixListener,
}

impl core::fmt::Debug for LocalIpcListener {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("LocalIpcListener")
            .field("address", &self.address)
            .finish()
    }
}

impl LocalIpcListener {
    /// Binds a local IPC listener at `config.address`.
    ///
    /// # Errors
    /// Returns `io::Error` if the pipe/socket cannot be created.
    pub fn bind(config: &IpcEndpointConfig) -> io::Result<Self> {
        #[cfg(target_os = "windows")]
        {
            let server = tokio::net::windows::named_pipe::ServerOptions::new()
                .first_pipe_instance(true)
                .create(&config.address)?;
            Ok(Self {
                address: config.address.clone(),
                next_server: server,
            })
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let path = Path::new(&config.address);
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent)?;
            }
            if path.exists() {
                let _ = std::fs::remove_file(path);
            }
            let listener = tokio::net::UnixListener::bind(path)?;
            let perms = std::fs::Permissions::from_mode(0o600);
            std::fs::set_permissions(path, perms)?;
            Ok(Self {
                address: config.address.clone(),
                listener,
            })
        }
    }

    /// Accepts the next incoming local IPC client connection.
    ///
    /// # Errors
    /// Returns `io::Error` if accepting fails.
    pub async fn accept(&mut self) -> io::Result<LocalIpcStream> {
        #[cfg(target_os = "windows")]
        {
            self.next_server.connect().await?;
            let replacement =
                tokio::net::windows::named_pipe::ServerOptions::new().create(&self.address)?;
            let connected = std::mem::replace(&mut self.next_server, replacement);
            Ok(LocalIpcStream {
                inner: WinPipeStream::Server(connected),
            })
        }
        #[cfg(unix)]
        {
            let (stream, _) = self.listener.accept().await?;
            Ok(LocalIpcStream { inner: stream })
        }
    }
}

/// Connects to a running local IPC listener at `config.address`.
///
/// # Errors
/// Returns `io::Error` if the daemon is not running or rejects the connection.
pub async fn connect_local_ipc(config: &IpcEndpointConfig) -> io::Result<LocalIpcStream> {
    #[cfg(target_os = "windows")]
    {
        let client = tokio::net::windows::named_pipe::ClientOptions::new().open(&config.address)?;
        Ok(LocalIpcStream {
            inner: WinPipeStream::Client(client),
        })
    }
    #[cfg(unix)]
    {
        let stream = tokio::net::UnixStream::connect(&config.address).await?;
        Ok(LocalIpcStream { inner: stream })
    }
}

/// Reads a single newline-delimited UTF-8 line capped at [`MAX_IPC_LINE_BYTES`].
///
/// # Errors
/// Returns `io::Error` on EOF, I/O error, or oversized line.
pub async fn read_ipc_line(stream: &mut LocalIpcStream) -> io::Result<String> {
    let mut reader = BufReader::new(stream);
    let mut buf = Vec::with_capacity(256);
    let mut total = 0usize;
    loop {
        let available = reader.fill_buf().await?;
        if available.is_empty() {
            if buf.is_empty() {
                return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "IPC EOF"));
            }
            break;
        }
        if let Some(pos) = available.iter().position(|&b| b == b'\n') {
            let take = pos + 1;
            total += take;
            if total > MAX_IPC_LINE_BYTES {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "IPC line too large",
                ));
            }
            buf.extend_from_slice(&available[..pos]);
            reader.consume(take);
            break;
        }
        let len = available.len();
        total += len;
        if total > MAX_IPC_LINE_BYTES {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "IPC line too large",
            ));
        }
        buf.extend_from_slice(available);
        reader.consume(len);
    }
    String::from_utf8(buf).map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "invalid UTF-8"))
}

/// Writes a single newline-delimited payload to the IPC stream and flushes it.
///
/// # Errors
/// Returns `io::Error` if writing or flushing fails.
pub async fn write_ipc_line(stream: &mut LocalIpcStream, line: &str) -> io::Result<()> {
    stream.write_all(line.as_bytes()).await?;
    stream.write_all(b"\n").await?;
    stream.flush().await
}
