use crate::{
    ipc::{self, Action, Request, Response},
    mcp::Pool,
    operations::contract_fingerprint,
};
use anyhow::{Context, Result, bail};
use fs2::FileExt;
use serde_json::json;
#[cfg(windows)]
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File, OpenOptions},
    io,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};
use tokio::{
    io::{AsyncRead, AsyncWrite},
    sync::Notify,
    task::JoinSet,
};

pub trait Stream: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> Stream for T {}
type Connection = Box<dyn Stream>;

#[derive(Debug)]
pub struct DaemonError {
    code: &'static str,
    message: &'static str,
    source: Option<io::Error>,
}

impl DaemonError {
    fn new(code: &'static str, message: &'static str) -> Self {
        Self {
            code,
            message,
            source: None,
        }
    }

    fn connect(source: io::Error) -> Self {
        let error = if endpoint_missing(&source) {
            Self::new("daemon_absent", "Daemon endpoint is absent")
        } else if source.kind() == io::ErrorKind::PermissionDenied {
            Self::new(
                "daemon_permission_denied",
                "Permission denied opening daemon endpoint",
            )
        } else if endpoint_busy(&source) {
            Self::new("daemon_busy", "Daemon endpoint is busy")
        } else {
            Self::new("daemon_connection_failed", "Cannot open daemon endpoint")
        };
        Self {
            source: Some(source),
            ..error
        }
    }

    pub fn code(&self) -> &'static str {
        self.code
    }
}

impl std::fmt::Display for DaemonError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(self.message)
    }
}

impl std::error::Error for DaemonError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        self.source.as_ref().map(|error| error as _)
    }
}

fn endpoint_missing(error: &io::Error) -> bool {
    #[cfg(unix)]
    return error.kind() == io::ErrorKind::NotFound;
    #[cfg(windows)]
    return error.raw_os_error()
        == Some(windows_sys::Win32::Foundation::ERROR_FILE_NOT_FOUND as i32);
}

fn endpoint_busy(error: &io::Error) -> bool {
    #[cfg(unix)]
    return error.kind() == io::ErrorKind::WouldBlock;
    #[cfg(windows)]
    return error.raw_os_error() == Some(windows_sys::Win32::Foundation::ERROR_PIPE_BUSY as i32);
}

pub fn runtime_dir() -> Result<PathBuf> {
    if let Some(path) = std::env::var_os("ECLIPSECTL_RUNTIME_DIR") {
        return Ok(path.into());
    }
    #[cfg(unix)]
    if let Some(path) = std::env::var_os("XDG_RUNTIME_DIR") {
        return Ok(PathBuf::from(path).join("eclipsectl-cli"));
    }
    Ok(dirs::cache_dir()
        .context("Cannot locate runtime directory")?
        .join("eclipsectl-cli/run"))
}

pub fn prepare_runtime(path: &Path) -> Result<()> {
    if fs::symlink_metadata(path).is_ok_and(|meta| meta.file_type().is_symlink()) {
        bail!("Runtime directory must not be a symlink");
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(path)?;
        let meta = fs::metadata(path)?;
        // SAFETY: geteuid has no preconditions.
        if meta.uid() != unsafe { libc::geteuid() } {
            bail!("Runtime directory is owned by another user");
        }
        fs::set_permissions(path, fs::Permissions::from_mode(0o700))?;
    }
    #[cfg(windows)]
    fs::create_dir_all(path)?;
    Ok(())
}

fn lock_file(path: &Path) -> Result<File> {
    let mut options = OpenOptions::new();
    options.read(true).write(true).create(true).truncate(false);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600).custom_flags(libc::O_NOFOLLOW);
    }
    Ok(options.open(path)?)
}

#[cfg(windows)]
fn endpoint(path: &Path) -> Result<String> {
    let sid = windows::current_user_sid()?;
    let hash = Sha256::digest(format!("{sid}:{}", path.display()).as_bytes());
    Ok(format!(r"\\.\pipe\eclipsectl-{:x}", hash))
}

#[cfg(unix)]
fn endpoint(path: &Path) -> Result<PathBuf> {
    Ok(path.join("daemon.sock"))
}

async fn connect(path: &Path) -> Result<Connection> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::FileTypeExt;
        let socket = endpoint(path)?;
        match tokio::net::UnixStream::connect(&socket).await {
            Ok(stream) => Ok(Box::new(stream)),
            Err(error) if error.kind() == io::ErrorKind::ConnectionRefused => {
                match fs::symlink_metadata(&socket) {
                    Ok(metadata) if metadata.file_type().is_socket() => Err(DaemonError {
                        source: Some(error),
                        ..DaemonError::new("daemon_absent", "Daemon socket has no listener")
                    }
                    .into()),
                    Ok(_) => Err(DaemonError::connect(error).into()),
                    Err(error) => Err(DaemonError::connect(error).into()),
                }
            }
            Err(error) => Err(DaemonError::connect(error).into()),
        }
    }
    #[cfg(windows)]
    return Ok(Box::new(connect_windows(path).await?));
}

#[cfg(windows)]
async fn connect_windows(path: &Path) -> Result<tokio::net::windows::named_pipe::NamedPipeClient> {
    let name = endpoint(path)?;
    let mut retries = 99;
    loop {
        match tokio::net::windows::named_pipe::ClientOptions::new().open(&name) {
            Ok(client) => return Ok(client),
            Err(e) if endpoint_busy(&e) && retries > 0 => {
                retries -= 1;
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            Err(e) => return Err(DaemonError::connect(e).into()),
        }
    }
}

pub async fn exchange_at(path: &Path, action: Action, timeout: Duration) -> Result<Response> {
    if !action.is_control() {
        let (_, mut stream) = status_at(path, Duration::from_secs(2))
            .await?
            .ok_or_else(endpoint_disappeared)?;
        return send_operation(&mut stream, action, timeout).await;
    }
    exchange_request_at(
        path,
        Request {
            version: ipc::CONTROL_VERSION,
            action,
        },
        timeout,
    )
    .await
}

pub async fn exchange_request_at(
    path: &Path,
    request: Request,
    timeout: Duration,
) -> Result<Response> {
    if !request.action.is_control() {
        bail!("Operation requests require daemon negotiation");
    }
    tokio::time::timeout(timeout, async {
        let mut stream = connect(path).await?;
        exchange(&mut stream, request).await
    })
    .await
    .map_err(|_| communication_timeout())?
}

async fn exchange(stream: &mut Connection, request: Request) -> Result<Response> {
    ipc::write_frame(stream, &request).await.map_err(|_| {
        DaemonError::new("daemon_communication_failed", "Cannot send daemon request")
    })?;
    ipc::read_frame(stream)
        .await
        .map_err(|error| match error.downcast::<io::Error>() {
            Ok(source) if source.kind() != io::ErrorKind::UnexpectedEof => DaemonError {
                source: Some(source),
                ..DaemonError::new("daemon_communication_failed", "Cannot read daemon response")
            },
            _ => invalid_response(),
        })
        .map_err(Into::into)
}

async fn send_operation(
    stream: &mut Connection,
    action: Action,
    timeout: Duration,
) -> Result<Response> {
    // A failed exchange is never retried: it may already have executed a write.
    tokio::time::timeout(
        timeout,
        exchange(
            stream,
            Request {
                version: ipc::VERSION,
                action,
            },
        ),
    )
    .await
    .map_err(|_| communication_timeout())?
}

fn communication_timeout() -> DaemonError {
    DaemonError::new(
        "daemon_timeout",
        "Daemon communication timed out; an operation may still be running",
    )
}

fn endpoint_disappeared() -> DaemonError {
    DaemonError::new("daemon_absent", "Daemon endpoint disappeared after startup")
}

fn invalid_response() -> DaemonError {
    DaemonError::new("daemon_invalid_response", "Invalid daemon response")
}

fn daemon_absent(error: &anyhow::Error) -> bool {
    error
        .downcast_ref::<DaemonError>()
        .is_some_and(|error| error.code() == "daemon_absent")
}

async fn status_at(path: &Path, timeout: Duration) -> Result<Option<(Response, Connection)>> {
    tokio::time::timeout(timeout, async {
        let mut stream = match connect(path).await {
            Ok(stream) => stream,
            Err(error) if daemon_absent(&error) => return Ok(None),
            Err(error) => return Err(error),
        };
        let response = exchange(
            &mut stream,
            Request {
                version: ipc::CONTROL_VERSION,
                action: Action::Status,
            },
        )
        .await?;
        validate_control(&response, true)?;
        Ok(Some((response, stream)))
    })
    .await
    .map_err(|_| communication_timeout())?
}

async fn shutdown_at(path: &Path) -> Result<Option<Response>> {
    match exchange_at(path, Action::Shutdown, Duration::from_secs(3)).await {
        Ok(response) => {
            validate_control(&response, false)?;
            Ok(Some(response))
        }
        Err(error) if daemon_absent(&error) => Ok(None),
        Err(error) => Err(error),
    }
}

fn validate_control(response: &Response, status: bool) -> Result<()> {
    if response.ok == response.error.is_some() || response.ok != response.result.is_some() {
        return Err(invalid_response().into());
    }
    if let Some(error) = &response.error {
        if error.code == "protocol_mismatch" {
            return Err(DaemonError::new(
                "protocol_mismatch",
                "CLI and daemon protocol versions differ; run eclipsectl daemon restart",
            )
            .into());
        }
        return Err(if status {
            DaemonError::new(
                "daemon_status_rejected",
                "Daemon rejected the status request",
            )
        } else {
            DaemonError::new("daemon_stop_rejected", "Daemon refused to stop")
        }
        .into());
    }
    let value = response.result.as_ref().ok_or_else(invalid_response)?;
    if status {
        let protocol = value["protocol"].as_u64().ok_or_else(invalid_response)?;
        let version = value["version"].as_str().ok_or_else(invalid_response)?;
        if value["running"] != true
            || value["pid"]
                .as_u64()
                .filter(|pid| *pid > 0 && u32::try_from(*pid).is_ok())
                .is_none()
        {
            return Err(invalid_response().into());
        }
        let fingerprint = value["contract_fingerprint"].as_str();
        if protocol == u64::from(ipc::CONTROL_VERSION)
            && fingerprint.is_none()
            && version == env!("CARGO_PKG_VERSION")
        {
            return Err(contract_mismatch().into());
        }
        if protocol != u64::from(ipc::VERSION) || version != env!("CARGO_PKG_VERSION") {
            return Err(DaemonError::new(
                "protocol_mismatch",
                "Daemon version or protocol differs from this CLI; run eclipsectl daemon restart",
            )
            .into());
        }
        if fingerprint != Some(contract_fingerprint()) {
            return Err(contract_mismatch().into());
        }
    } else if value["stopping"] != true {
        return Err(invalid_response().into());
    }
    Ok(())
}

fn contract_mismatch() -> DaemonError {
    DaemonError::new(
        "daemon_contract_mismatch",
        "Daemon operation contract is missing or differs from this CLI; run eclipsectl daemon restart",
    )
}

fn lock_contended(error: &io::Error) -> bool {
    let contention = fs2::lock_contended_error();
    match (error.raw_os_error(), contention.raw_os_error()) {
        (Some(actual), Some(expected)) => actual == expected,
        _ => error.kind() == io::ErrorKind::WouldBlock,
    }
}

pub async fn ensure_at(path: &Path) -> Result<()> {
    ensure_connected(path).await.map(|_| ())
}

async fn ensure_connected(path: &Path) -> Result<(Response, Connection)> {
    prepare_runtime(path)?;
    if let Some(connected) = status_at(path, Duration::from_secs(2)).await? {
        return Ok(connected);
    }
    let lock = lock_file(&path.join("startup.lock"))?;
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        match lock.try_lock_exclusive() {
            Ok(()) => break,
            Err(e) if lock_contended(&e) => {
                if let Some(connected) = status_at(path, Duration::from_secs(1)).await? {
                    return Ok(connected);
                }
                if Instant::now() >= deadline {
                    bail!("Timed out waiting for daemon startup lock");
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            Err(e) => return Err(e.into()),
        }
    }
    if let Some(connected) = status_at(path, Duration::from_secs(2)).await? {
        return Ok(connected);
    }
    // No credentials are passed in the process command line or daemon metadata.
    #[cfg(windows)]
    let mut child = windows::spawn_daemon(path)?;
    #[cfg(unix)]
    let mut child = {
        use std::os::unix::process::CommandExt;
        use std::process::Stdio;
        let mut command = std::process::Command::new(std::env::current_exe()?);
        command
            .args(["daemon", "serve"])
            .env("ECLIPSECTL_RUNTIME_DIR", path)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        // SAFETY: setsid is async-signal-safe and touches no Rust runtime state.
        unsafe {
            command.pre_exec(|| {
                if libc::setsid() == -1 {
                    Err(std::io::Error::last_os_error())
                } else {
                    Ok(())
                }
            });
        }
        command.spawn().context("Cannot start eclipsectl daemon")?
    };
    loop {
        if let Some(connected) = status_at(path, Duration::from_secs(1)).await? {
            // Reap an exiting child without keeping the CLI alive for the daemon lifetime.
            let _ = child.try_wait();
            return Ok(connected);
        }
        if let Some(code) = child.try_wait()? {
            bail!(
                "Daemon exited with {code}; run eclipsectl daemon serve --verbose for diagnostics"
            );
        }
        if Instant::now() >= deadline {
            bail!(
                "Daemon startup timed out; run eclipsectl daemon serve --verbose for diagnostics"
            );
        }
        tokio::time::sleep(Duration::from_millis(40)).await;
    }
}

pub async fn request(action: Action, timeout: Duration) -> Result<Response> {
    let path = runtime_dir()?;
    let (_, mut stream) = ensure_connected(&path).await?;
    send_operation(&mut stream, action, timeout).await
}

pub async fn status() -> Result<Response> {
    let path = runtime_dir()?;
    Ok(status_at(&path, Duration::from_secs(2))
        .await?
        .map(|(response, _)| response)
        .unwrap_or_else(|| Response::success(json!({"running": false}))))
}

pub async fn sessions() -> Result<Response> {
    let path = runtime_dir()?;
    let Some((_, mut stream)) = status_at(&path, Duration::from_secs(2)).await? else {
        return Ok(Pool::default().sessions_report(false));
    };
    send_operation(&mut stream, Action::Sessions, Duration::from_secs(2)).await
}

pub async fn stop() -> Result<Response> {
    let path = runtime_dir()?;
    Ok(shutdown_at(&path)
        .await?
        .unwrap_or_else(|| Response::success(json!({"running": false}))))
}

#[cfg(windows)]
pub async fn stop_verified(expected_pids: &[u32]) -> Result<Response> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::System::Pipes::GetNamedPipeServerProcessId;

    let path = runtime_dir()?;
    let response = tokio::time::timeout(Duration::from_secs(3), async {
        let client = connect_windows(&path).await?;
        let mut pid = 0;
        // SAFETY: the connected pipe handle and writable PID are live throughout the call.
        if unsafe { GetNamedPipeServerProcessId(client.as_raw_handle(), &mut pid) } == 0 {
            return Err(io::Error::last_os_error().into());
        }
        if !expected_pids.contains(&pid) {
            return Err(DaemonError::new(
                "daemon_pid_mismatch",
                "The selected runtime belongs to a different process",
            )
            .into());
        }
        let mut stream: Connection = Box::new(client);
        exchange(
            &mut stream,
            Request {
                version: ipc::CONTROL_VERSION,
                action: Action::Shutdown,
            },
        )
        .await
    })
    .await
    .map_err(|_| communication_timeout())??;
    validate_control(&response, false)?;
    Ok(response)
}

pub async fn restart() -> Result<Response> {
    let path = runtime_dir()?;
    shutdown_at(&path).await?;
    let deadline = Instant::now() + Duration::from_secs(15);
    // The daemon holds this lock until all active operations have drained.
    prepare_runtime(&path)?;
    loop {
        let lock = lock_file(&path.join("daemon.lock"))?;
        match lock.try_lock_exclusive() {
            Ok(()) => break,
            Err(error) if lock_contended(&error) => {}
            Err(error) => return Err(error.into()),
        }
        if Instant::now() >= deadline {
            return Err(DaemonError::new(
                "daemon_drain_timeout",
                "Daemon is draining active operations; restart again after they finish",
            )
            .into());
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    ensure_connected(&path).await.map(|(response, _)| response)
}

struct Listener {
    #[cfg(unix)]
    inner: tokio::net::UnixListener,
    #[cfg(windows)]
    inner: tokio::net::windows::named_pipe::NamedPipeServer,
    #[cfg(windows)]
    name: String,
}

impl Listener {
    fn bind(path: &Path) -> Result<Self> {
        #[cfg(unix)]
        {
            use std::os::unix::fs::{FileTypeExt, PermissionsExt};
            let socket = endpoint(path)?;
            match fs::symlink_metadata(&socket) {
                Ok(metadata) if metadata.file_type().is_socket() => fs::remove_file(&socket)?,
                Ok(_) => bail!("Daemon endpoint exists and is not a socket"),
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => return Err(error.into()),
            }
            let inner = tokio::net::UnixListener::bind(&socket)?;
            fs::set_permissions(&socket, fs::Permissions::from_mode(0o600))?;
            Ok(Self { inner })
        }
        #[cfg(windows)]
        {
            let name = endpoint(path)?;
            Ok(Self {
                inner: windows::create_pipe(&name, true)?,
                name,
            })
        }
    }

    async fn accept(&mut self) -> Result<Connection> {
        #[cfg(unix)]
        {
            Ok(Box::new(self.inner.accept().await?.0))
        }
        #[cfg(windows)]
        {
            self.inner.connect().await?;
            let next = windows::create_pipe(&self.name, false)?;
            Ok(Box::new(std::mem::replace(&mut self.inner, next)))
        }
    }
}

pub async fn serve_at(path: &Path, idle_timeout: Duration) -> Result<()> {
    prepare_runtime(path)?;
    let lock = lock_file(&path.join("daemon.lock"))?;
    lock.try_lock_exclusive()
        .context("A daemon is already running")?;
    let mut listener = Listener::bind(path)?;
    let pool = Arc::new(Pool::default());
    let stopping = Arc::new(AtomicBool::new(false));
    let notify = Arc::new(Notify::new());
    let mut tasks = JoinSet::new();
    let mut last_activity = Instant::now();
    let mut tick = tokio::time::interval(Duration::from_millis(100));
    let mut sweep_tick = tokio::time::interval(Duration::from_secs(15));
    let mut sweeper = JoinSet::new();
    tracing::info!("daemon ready");
    loop {
        tokio::select! {
            accepted = listener.accept() => {
                let stream = accepted?;
                let pool = pool.clone(); let stopping = stopping.clone(); let notify = notify.clone();
                last_activity = Instant::now();
                tasks.spawn(async move {
                    if handle(stream, pool, stopping, notify).await.is_err() {
                        // Request data and MCP errors may contain secrets; never log them here.
                        tracing::debug!("IPC client disconnected");
                    }
                });
            },
            Some(_) = tasks.join_next(), if !tasks.is_empty() => { last_activity = Instant::now(); },
            _ = tick.tick() => { if tasks.is_empty() && last_activity.elapsed() >= idle_timeout { break; } },
            _ = sweep_tick.tick(), if sweeper.is_empty() => {
                let pool = pool.clone();
                sweeper.spawn(async move { pool.prune_idle().await });
            },
            Some(_) = sweeper.join_next(), if !sweeper.is_empty() => {},
            _ = notify.notified() => { if stopping.load(Ordering::Acquire) { break; } },
            _ = shutdown_signal() => { break; },
        }
    }
    drop(listener);
    while tasks.join_next().await.is_some() {}
    while sweeper.join_next().await.is_some() {}
    pool.close().await;
    #[cfg(unix)]
    {
        let _ = fs::remove_file(endpoint(path)?);
    }
    drop(lock);
    Ok(())
}

async fn shutdown_signal() {
    #[cfg(unix)]
    {
        if let Ok(mut signal) =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
        {
            tokio::select! { _ = signal.recv() => {}, _ = tokio::signal::ctrl_c() => {} }
        } else {
            let _ = tokio::signal::ctrl_c().await;
        }
    }
    #[cfg(windows)]
    {
        let _ = tokio::signal::ctrl_c().await;
    }
}

async fn handle(
    mut stream: Connection,
    pool: Arc<Pool>,
    stopping: Arc<AtomicBool>,
    notify: Arc<Notify>,
) -> Result<()> {
    let mut request: Request =
        tokio::time::timeout(Duration::from_secs(10), ipc::read_frame(&mut stream)).await??;

    let negotiated =
        request.version == ipc::CONTROL_VERSION && matches!(request.action, Action::Status);
    if negotiated {
        let status = Response::success(json!({
            "running": true,
            "pid": std::process::id(),
            "protocol": ipc::VERSION,
            "version": env!("CARGO_PKG_VERSION"),
            "contract_fingerprint": contract_fingerprint(),
        }));
        tokio::time::timeout(
            Duration::from_secs(30),
            ipc::write_frame(&mut stream, &status),
        )
        .await??;
        // A standalone status client closes the connection after the first reply.
        request = match tokio::time::timeout(Duration::from_secs(10), ipc::read_frame(&mut stream))
            .await?
        {
            Ok(request) => request,
            Err(error)
                if error
                    .downcast_ref::<io::Error>()
                    .is_some_and(|e| e.kind() == io::ErrorKind::UnexpectedEof) =>
            {
                return Ok(());
            }
            Err(error) => return Err(error),
        };
    }

    let reply = if !negotiated
        && request.version == ipc::CONTROL_VERSION
        && matches!(request.action, Action::Shutdown)
    {
        stopping.store(true, Ordering::Release);
        Response::success(json!({"stopping":true}))
    } else if request.version != ipc::VERSION || !negotiated {
        Response::error(
            "protocol_mismatch",
            "Daemon operations require compatible IPC negotiation; run eclipsectl daemon restart",
        )
    } else {
        match request.action {
            Action::Status | Action::Shutdown => {
                Response::error("invalid_request", "Expected an operation after status")
            }
            Action::Call { config, call } => pool.call(&config, &call).await,
            Action::Sessions => pool.sessions_report(true),
            Action::Doctor { config } => pool.doctor(&config).await,
            Action::DoctorCompatibility { config } => crate::compatibility::check(&config).await,
        }
    };
    let result = tokio::time::timeout(
        Duration::from_secs(30),
        ipc::write_frame(&mut stream, &reply),
    )
    .await?;
    if stopping.load(Ordering::Acquire) {
        notify.notify_one();
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn permission_and_busy_errors_keep_their_native_cause() {
        #[cfg(unix)]
        let errors = [libc::EACCES, libc::EAGAIN];
        #[cfg(windows)]
        let errors = [
            windows_sys::Win32::Foundation::ERROR_ACCESS_DENIED as i32,
            windows_sys::Win32::Foundation::ERROR_PIPE_BUSY as i32,
        ];
        for (native, expected) in errors
            .into_iter()
            .zip(["daemon_permission_denied", "daemon_busy"])
        {
            let error = DaemonError::connect(io::Error::from_raw_os_error(native));
            assert_eq!(error.code(), expected);
            assert_eq!(error.source.unwrap().raw_os_error(), Some(native));
        }
    }
}

#[cfg(windows)]
mod windows {
    use super::*;
    use windows_sys::Win32::{
        Foundation::{CloseHandle, LocalFree},
        Security::{
            Authorization::{
                ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW,
            },
            GetTokenInformation, SECURITY_ATTRIBUTES, TOKEN_QUERY, TOKEN_USER, TokenUser,
        },
        System::Threading::{
            CREATE_NEW_PROCESS_GROUP, CREATE_NO_WINDOW, CREATE_UNICODE_ENVIRONMENT, CreateProcessW,
            GetCurrentProcess, GetExitCodeProcess, OpenProcessToken, PROCESS_INFORMATION,
            STARTF_USESTDHANDLES, STARTUPINFOW,
        },
    };

    pub struct Child(windows_sys::Win32::Foundation::HANDLE);
    impl Child {
        pub fn try_wait(&mut self) -> Result<Option<u32>> {
            let mut code = 0;
            // SAFETY: self owns a live process handle until Drop.
            if unsafe { GetExitCodeProcess(self.0, &mut code) } == 0 {
                return Err(std::io::Error::last_os_error().into());
            }
            Ok((code != 259).then_some(code)) // STILL_ACTIVE
        }
    }
    impl Drop for Child {
        fn drop(&mut self) {
            unsafe {
                CloseHandle(self.0);
            }
        }
    }

    pub fn spawn_daemon(path: &Path) -> Result<Child> {
        use std::{ffi::OsString, os::windows::ffi::OsStrExt};
        let exe = std::env::current_exe()?;
        let application: Vec<u16> = exe.as_os_str().encode_wide().chain(Some(0)).collect();
        let mut line = OsString::from("\"");
        line.push(&exe);
        line.push("\" daemon serve");
        let mut command: Vec<u16> = line.encode_wide().chain(Some(0)).collect();
        let mut environment: std::collections::BTreeMap<OsString, OsString> =
            std::env::vars_os().collect();
        environment.insert(
            OsString::from("ECLIPSECTL_RUNTIME_DIR"),
            path.as_os_str().to_owned(),
        );
        let mut block: Vec<u16> = Vec::new();
        for (key, value) in environment {
            block.extend(key.encode_wide());
            block.push(b'=' as u16);
            block.extend(value.encode_wide());
            block.push(0);
        }
        block.push(0);
        // Command::spawn inherits handles on Windows. Explicitly disable inheritance so a
        // background daemon cannot retain the caller's pipeline or startup file locks.
        // SAFETY: all pointers reference correctly terminated buffers alive for this call.
        unsafe {
            let mut startup: STARTUPINFOW = std::mem::zeroed();
            startup.cb = std::mem::size_of::<STARTUPINFOW>() as u32;
            startup.dwFlags = STARTF_USESTDHANDLES;
            let mut info: PROCESS_INFORMATION = std::mem::zeroed();
            if CreateProcessW(
                application.as_ptr(),
                command.as_mut_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                0,
                CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP | CREATE_UNICODE_ENVIRONMENT,
                block.as_ptr().cast(),
                std::ptr::null(),
                &startup,
                &mut info,
            ) == 0
            {
                return Err(std::io::Error::last_os_error())
                    .context("Cannot start eclipsectl daemon");
            }
            CloseHandle(info.hThread);
            Ok(Child(info.hProcess))
        }
    }

    pub fn current_user_sid() -> Result<String> {
        // SAFETY: all buffers outlive the Win32 calls; allocated handles and strings are released.
        unsafe {
            let mut token = std::ptr::null_mut();
            if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
                return Err(std::io::Error::last_os_error().into());
            }
            let mut bytes = 0;
            GetTokenInformation(token, TokenUser, std::ptr::null_mut(), 0, &mut bytes);
            let mut buffer = vec![0usize; (bytes as usize).div_ceil(std::mem::size_of::<usize>())];
            let ok = GetTokenInformation(
                token,
                TokenUser,
                buffer.as_mut_ptr().cast(),
                bytes,
                &mut bytes,
            );
            CloseHandle(token);
            if ok == 0 {
                return Err(std::io::Error::last_os_error().into());
            }
            let info = &*buffer.as_ptr().cast::<TOKEN_USER>();
            let mut text = std::ptr::null_mut();
            if ConvertSidToStringSidW(info.User.Sid, &mut text) == 0 {
                return Err(std::io::Error::last_os_error().into());
            }
            let mut len = 0;
            while *text.add(len) != 0 {
                len += 1;
            }
            let sid = String::from_utf16_lossy(std::slice::from_raw_parts(text, len));
            LocalFree(text.cast());
            Ok(sid)
        }
    }

    pub fn create_pipe(
        name: &str,
        first: bool,
    ) -> Result<tokio::net::windows::named_pipe::NamedPipeServer> {
        let sid = current_user_sid()?;
        let sddl: Vec<u16> = format!("D:P(A;;GA;;;{sid})\0").encode_utf16().collect();
        // SAFETY: the security descriptor is valid until create_with_security_attributes_raw returns.
        unsafe {
            let mut descriptor = std::ptr::null_mut();
            if ConvertStringSecurityDescriptorToSecurityDescriptorW(
                sddl.as_ptr(),
                1,
                &mut descriptor,
                std::ptr::null_mut(),
            ) == 0
            {
                return Err(std::io::Error::last_os_error().into());
            }
            let mut attributes = SECURITY_ATTRIBUTES {
                nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
                lpSecurityDescriptor: descriptor,
                bInheritHandle: 0,
            };
            let result = tokio::net::windows::named_pipe::ServerOptions::new()
                .first_pipe_instance(first)
                .reject_remote_clients(true)
                .create_with_security_attributes_raw(
                    name,
                    (&mut attributes as *mut SECURITY_ATTRIBUTES).cast(),
                );
            LocalFree(descriptor);
            Ok(result?)
        }
    }
}
