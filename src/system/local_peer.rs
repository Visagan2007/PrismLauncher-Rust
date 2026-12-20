//! Rust launcher coordination for a single data directory.

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    env,
    ffi::OsString,
    fs::{self, File, OpenOptions, TryLockError},
    io::{self, Read, Write},
    net::{Ipv4Addr, SocketAddr, SocketAddrV4, TcpListener, TcpStream},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, RecvTimeoutError, Sender, SyncSender},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};
use uuid::Uuid;

const LOCK: &str = ".prism-rust-local-peer.lock";
const ENDPOINT: &str = ".prism-rust-local-peer.json";
const MAGIC: &[u8; 8] = b"PRISMR01";
const MAX_ENDPOINT: usize = 4096;
const MAX_REQUEST: usize = 64 * 1024;
const MAX_ARGS: usize = 256;
const QUEUE_DEPTH: usize = 16;
const POLL: Duration = Duration::from_millis(25);
const START_TIMEOUT: Duration = Duration::from_secs(5);
const CONNECT_TIMEOUT: Duration = Duration::from_millis(250);
const FRAME_TIMEOUT: Duration = Duration::from_secs(2);
const REPLY_TIMEOUT: Duration = Duration::from_secs(10);

pub(crate) enum StartPeer {
    Primary(LocalPeer),
    Forwarded(i32),
}

pub(crate) struct PeerRequest {
    args: Vec<OsString>,
    working_dir: PathBuf,
    response: Sender<i32>,
    deadline: Instant,
}

impl PeerRequest {
    pub(crate) fn argv(&self) -> &[OsString] {
        &self.args
    }

    pub(crate) fn working_dir(&self) -> &Path {
        &self.working_dir
    }

    pub(crate) fn reply(self, status: i32) {
        let _ = self.response.send(status);
    }
}

type Waker = Arc<dyn Fn() + Send + Sync>;

#[derive(Default)]
struct Control {
    stop: AtomicBool,
    waker: Mutex<Option<Waker>>,
}

impl Control {
    fn wake(&self) {
        let waker = self.waker.lock().ok().and_then(|slot| slot.clone());
        if let Some(waker) = waker {
            waker();
        }
    }
}

pub(crate) struct LocalPeer {
    _lock: File,
    endpoint_path: PathBuf,
    control: Arc<Control>,
    inbox: Receiver<PeerRequest>,
    shutdown: Option<mio::Waker>,
    worker: Option<JoinHandle<()>>,
}

impl LocalPeer {
    pub(crate) fn try_recv(&self) -> Option<PeerRequest> {
        while let Ok(request) = self.inbox.try_recv() {
            if Instant::now() < request.deadline {
                return Some(request);
            }
            request.reply(1);
        }
        None
    }

    pub(crate) fn set_waker(&self, waker: impl Fn() + Send + Sync + 'static) {
        if let Ok(mut slot) = self.control.waker.lock() {
            *slot = Some(Arc::new(waker));
        }
        // Requests can arrive while the primary is constructing its application.
        self.control.wake();
    }
}

impl Drop for LocalPeer {
    fn drop(&mut self) {
        self.control.stop.store(true, Ordering::Release);
        if let Some(worker) = self.worker.take() {
            if let Some(shutdown) = &self.shutdown {
                let _ = shutdown.wake();
            }
            let _ = worker.join();
        }
        let _ = fs::remove_file(&self.endpoint_path);
        // Keep the lock file itself so contenders always lock the same file.
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Endpoint {
    port: u16,
    secret: [u8; 32],
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Arguments {
    argv: Vec<OsString>,
    working_dir: OsString,
}

fn open_peer_lock(root: &Path) -> Result<(File, PathBuf)> {
    fs::create_dir_all(root).context("Create local peer data directory")?;
    let root = root
        .canonicalize()
        .context("Resolve local peer data directory")?;
    let lock_path = root.join(LOCK);
    let endpoint_path = root.join(ENDPOINT);
    check_regular(&lock_path)?;
    check_regular(&endpoint_path)?;
    let mut options = OpenOptions::new();
    options.read(true).write(true).create(true).truncate(false);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.custom_flags(0x00200000); // FILE_FLAG_OPEN_REPARSE_POINT
    }
    let lock = options.open(&lock_path).context("Open local peer lock")?;
    ensure!(
        lock.metadata()?.is_file(),
        "Local peer lock is not a regular file"
    );
    Ok((lock, endpoint_path))
}

/// An updater must never forward its arguments to a running launcher.
pub(crate) fn lock_for_update(root: &Path) -> Result<File> {
    let (lock, _) = open_peer_lock(root)?;
    match lock.try_lock() {
        Ok(()) => Ok(lock),
        Err(TryLockError::WouldBlock) => anyhow::bail!("Close the launcher using this data directory before installing an update"),
        Err(TryLockError::Error(error)) => Err(error).context("Lock launcher data directory for update"),
    }
}

pub(crate) fn start(root: &Path, argv: Vec<OsString>) -> Result<StartPeer> {
    let (lock, endpoint_path) = open_peer_lock(root)?;

    let deadline = Instant::now() + START_TIMEOUT;
    loop {
        match lock.try_lock() {
            Ok(()) => return become_primary(lock, endpoint_path).map(StartPeer::Primary),
            Err(TryLockError::WouldBlock) => {}
            Err(TryLockError::Error(error)) => return Err(error).context("Lock local peer"),
        }
        if let Ok(endpoint) = read_endpoint(&endpoint_path)
            && let Ok(mut socket) = connect(&endpoint, deadline)
        {
            // From here onward the request might reach the app even on an I/O error.
            // Never repeat a request after starting to write its arguments.
            return send(&mut socket, argv).map(StartPeer::Forwarded);
        }
        ensure!(
            Instant::now() < deadline,
            "Unable to reach the launcher already running for this data directory"
        );
        thread::sleep(POLL);
    }
}

fn become_primary(lock: File, endpoint_path: PathBuf) -> Result<LocalPeer> {
    let listener =
        TcpListener::bind(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0)).context("Bind local peer")?;
    listener
        .set_nonblocking(true)
        .context("Set local peer listener nonblocking")?;
    let mut listener = mio::net::TcpListener::from_std(listener);
    let mut poll = mio::Poll::new().context("Create local peer poller")?;
    poll.registry()
        .register(&mut listener, mio::Token(0), mio::Interest::READABLE)
        .context("Register local peer listener")?;
    let shutdown = mio::Waker::new(poll.registry(), mio::Token(1))
        .context("Create local peer shutdown signal")?;
    let mut secret = [0; 32];
    secret[..16].copy_from_slice(Uuid::new_v4().as_bytes());
    secret[16..].copy_from_slice(Uuid::new_v4().as_bytes());
    let local_addr = listener.local_addr()?;
    let endpoint = Endpoint {
        port: local_addr.port(),
        secret,
    };
    publish_endpoint(&endpoint_path, &endpoint)?;

    let (outbox, inbox) = mpsc::sync_channel(QUEUE_DEPTH);
    let control = Arc::new(Control::default());
    let worker_control = control.clone();
    let worker = thread::Builder::new()
        .name("prism-local-peer".to_owned())
        .spawn(move || accept(&listener, &mut poll, &secret, &outbox, &worker_control));
    let worker = match worker {
        Ok(worker) => worker,
        Err(error) => {
            let _ = fs::remove_file(&endpoint_path);
            return Err(error).context("Start local peer worker");
        }
    };
    Ok(LocalPeer {
        _lock: lock,
        endpoint_path,
        control,
        inbox,
        shutdown: Some(shutdown),
        worker: Some(worker),
    })
}

fn check_regular(path: &Path) -> Result<()> {
    match fs::symlink_metadata(path) {
        Ok(metadata) => ensure!(metadata.is_file(), "Local peer path is not a regular file"),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error).context("Inspect local peer path"),
    }
    Ok(())
}

fn publish_endpoint(path: &Path, endpoint: &Endpoint) -> Result<()> {
    check_regular(path)?;
    let mut file = tempfile::NamedTempFile::new_in(path.parent().context("Missing data root")?)?;
    make_endpoint_private(&file)?;
    serde_json::to_writer(file.as_file_mut(), endpoint)?;
    file.as_file().sync_all()?;
    file.persist(path).context("Publish local peer endpoint")?;
    Ok(())
}

fn read_endpoint(path: &Path) -> Result<Endpoint> {
    check_regular(path)?;
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.custom_flags(0x00200000); // FILE_FLAG_OPEN_REPARSE_POINT
    }
    let file = options.open(path)?;
    let metadata = file.metadata()?;
    ensure!(
        metadata.is_file(),
        "Local peer endpoint is not a regular file"
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        ensure!(
            metadata.permissions().mode() & 0o077 == 0,
            "Local peer endpoint permissions are not private"
        );
    }
    let mut contents = Vec::new();
    file.take((MAX_ENDPOINT + 1) as u64)
        .read_to_end(&mut contents)?;
    ensure!(
        contents.len() <= MAX_ENDPOINT,
        "Invalid local peer endpoint"
    );
    // Do not propagate JSON errors that may include parts of the credential.
    let endpoint: Endpoint = serde_json::from_slice(&contents)
        .map_err(|_| anyhow::anyhow!("Invalid local peer endpoint"))?;
    ensure!(endpoint.port != 0, "Invalid local peer endpoint");
    Ok(endpoint)
}

#[cfg(unix)]
fn make_endpoint_private(file: &tempfile::NamedTempFile) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    file.as_file()
        .set_permissions(fs::Permissions::from_mode(0o600))?;
    Ok(())
}

#[cfg(windows)]
fn make_endpoint_private(file: &tempfile::NamedTempFile) -> Result<()> {
    use std::{ffi::c_void, os::windows::ffi::OsStrExt, ptr::null_mut};

    #[link(name = "advapi32")]
    unsafe extern "system" {
        fn ConvertStringSecurityDescriptorToSecurityDescriptorW(
            string: *const u16,
            revision: u32,
            descriptor: *mut *mut c_void,
            length: *mut u32,
        ) -> i32;
        fn SetFileSecurityW(filename: *const u16, information: u32, descriptor: *mut c_void)
        -> i32;
    }
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn LocalFree(memory: *mut c_void) -> *mut c_void;
    }

    let descriptor: Vec<u16> = "D:P(A;;FA;;;OW)".encode_utf16().chain([0]).collect();
    let path: Vec<u16> = file.path().as_os_str().encode_wide().chain([0]).collect();
    let mut parsed = null_mut();
    // The temporary file is still empty. Only write the token after limiting access to its owner.
    // Both inputs are live NUL-terminated buffers, and the returned descriptor is freed below.
    unsafe {
        if ConvertStringSecurityDescriptorToSecurityDescriptorW(
            descriptor.as_ptr(),
            1,
            &mut parsed,
            null_mut(),
        ) == 0
        {
            return Err(io::Error::last_os_error())
                .context("Create private local peer permissions");
        }
        const DACL_SECURITY_INFORMATION: u32 = 0x4;
        const PROTECTED_DACL_SECURITY_INFORMATION: u32 = 0x80000000;
        let result = if SetFileSecurityW(
            path.as_ptr(),
            DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
            parsed,
        ) == 0
        {
            Err(io::Error::last_os_error()).context("Set private local peer permissions")
        } else {
            Ok(())
        };
        LocalFree(parsed);
        result
    }
}

fn connect(endpoint: &Endpoint, deadline: Instant) -> Result<DeadlineSocket> {
    let addr = SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::LOCALHOST, endpoint.port));
    let socket = TcpStream::connect_timeout(&addr, remaining(deadline)?.min(CONNECT_TIMEOUT))?;
    let mut socket = DeadlineSocket {
        socket,
        deadline: deadline.min(Instant::now() + FRAME_TIMEOUT),
    };
    let client_nonce = *Uuid::new_v4().as_bytes();
    socket.write_all(MAGIC)?;
    socket.write_all(&client_nonce)?;
    let mut server_nonce = [0; 16];
    let mut server_proof = [0; 32];
    socket.read_exact(&mut server_nonce)?;
    socket.read_exact(&mut server_proof)?;
    ensure!(
        same_proof(
            &server_proof,
            &proof(&endpoint.secret, b"server", &client_nonce, &server_nonce)
        ),
        "Invalid local peer server identity"
    );
    socket.write_all(&proof(
        &endpoint.secret,
        b"client",
        &client_nonce,
        &server_nonce,
    ))?;
    Ok(socket)
}

fn send(socket: &mut DeadlineSocket, argv: Vec<OsString>) -> Result<i32> {
    ensure!(argv.len() <= MAX_ARGS, "Too many local peer arguments");
    let working_dir = env::current_dir()
        .context("Read working directory for local peer request")?
        .into_os_string();
    let data = serde_json::to_vec(&Arguments { argv, working_dir })?;
    ensure!(
        data.len() <= MAX_REQUEST,
        "Local peer arguments exceed the size limit"
    );
    socket.deadline = Instant::now() + FRAME_TIMEOUT;
    socket
        .write_all(&(data.len() as u32).to_be_bytes())
        .context("Write local peer request")?;
    socket
        .write_all(&data)
        .context("Write local peer request")?;
    socket.deadline = Instant::now() + REPLY_TIMEOUT + FRAME_TIMEOUT;
    let mut response = [0; 4];
    socket
        .read_exact(&mut response)
        .context("Read local peer acknowledgement")?;
    Ok(i32::from_be_bytes(response))
}

fn accept(
    listener: &mio::net::TcpListener,
    poll: &mut mio::Poll,
    secret: &[u8; 32],
    outbox: &SyncSender<PeerRequest>,
    control: &Control,
) {
    let mut events = mio::Events::with_capacity(2);
    while !control.stop.load(Ordering::Acquire) {
        match listener.accept() {
            Ok((socket, address)) => {
                if control.stop.load(Ordering::Acquire) {
                    break;
                }
                if address.ip().is_loopback() {
                    let _ = handle(socket.into(), secret, outbox, control);
                }
            }
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                // Wait for a real client or the local shutdown signal. A bounded
                // timeout also lets shutdown finish if waking the poller fails.
                if let Err(error) = poll.poll(&mut events, Some(Duration::from_secs(1)))
                    && error.kind() != io::ErrorKind::Interrupted
                {
                    break;
                }
            }
            Err(_) => break,
        }
    }
}

fn handle(
    socket: TcpStream,
    secret: &[u8; 32],
    outbox: &SyncSender<PeerRequest>,
    control: &Control,
) -> Result<()> {
    socket.set_nonblocking(false)?;
    let mut socket = DeadlineSocket {
        socket,
        deadline: Instant::now() + FRAME_TIMEOUT,
    };
    let mut magic = [0; 8];
    let mut client_nonce = [0; 16];
    socket.read_exact(&mut magic)?;
    ensure!(&magic == MAGIC, "Unknown local peer protocol");
    socket.read_exact(&mut client_nonce)?;
    let server_nonce = *Uuid::new_v4().as_bytes();
    socket.write_all(&server_nonce)?;
    socket.write_all(&proof(secret, b"server", &client_nonce, &server_nonce))?;
    let mut client_proof = [0; 32];
    socket.read_exact(&mut client_proof)?;
    ensure!(
        same_proof(
            &client_proof,
            &proof(secret, b"client", &client_nonce, &server_nonce)
        ),
        "Invalid local peer client identity"
    );

    socket.deadline = Instant::now() + FRAME_TIMEOUT;
    let mut header = [0; 4];
    socket.read_exact(&mut header)?;
    let size = u32::from_be_bytes(header) as usize;
    ensure!(
        size <= MAX_REQUEST,
        "Local peer request exceeds the size limit"
    );
    let mut data = vec![0; size];
    socket.read_exact(&mut data)?;
    let request: Arguments = serde_json::from_slice(&data)?;
    ensure!(
        request.argv.len() <= MAX_ARGS,
        "Too many local peer arguments"
    );
    let working_dir = PathBuf::from(request.working_dir);
    ensure!(
        working_dir.is_absolute(),
        "Invalid local peer working directory"
    );
    let (response, receive) = mpsc::channel();
    let deadline = Instant::now() + REPLY_TIMEOUT;
    outbox
        .try_send(PeerRequest {
            args: request.argv,
            working_dir,
            response,
            deadline,
        })
        .map_err(|_| anyhow::anyhow!("Local peer request queue is unavailable"))?;
    control.wake();
    let status = wait_for_reply(&receive, control, deadline);
    socket.deadline = Instant::now() + FRAME_TIMEOUT;
    socket.write_all(&status.to_be_bytes())?;
    Ok(())
}

fn wait_for_reply(receive: &Receiver<i32>, control: &Control, deadline: Instant) -> i32 {
    while Instant::now() < deadline && !control.stop.load(Ordering::Acquire) {
        match receive.recv_timeout(POLL) {
            Ok(status) => return status,
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break,
        }
    }
    // A reply can already be buffered while the UI closes the primary.
    receive.try_recv().unwrap_or(1)
}

struct DeadlineSocket {
    socket: TcpStream,
    deadline: Instant,
}

fn remaining(deadline: Instant) -> io::Result<Duration> {
    let remaining = deadline.saturating_duration_since(Instant::now());
    if remaining.is_zero() {
        return Err(io::Error::new(
            io::ErrorKind::TimedOut,
            "local peer timed out",
        ));
    }
    Ok(remaining.max(Duration::from_millis(1)))
}

impl Read for DeadlineSocket {
    fn read(&mut self, data: &mut [u8]) -> io::Result<usize> {
        self.socket
            .set_read_timeout(Some(remaining(self.deadline)?))?;
        self.socket.read(data)
    }
}

impl Write for DeadlineSocket {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        self.socket
            .set_write_timeout(Some(remaining(self.deadline)?))?;
        self.socket.write(data)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.socket.flush()
    }
}

fn proof(
    secret: &[u8; 32],
    role: &[u8],
    client_nonce: &[u8; 16],
    server_nonce: &[u8; 16],
) -> [u8; 32] {
    // HMAC-SHA-256 with a fixed-length key and message layout.
    let mut inner_pad = [0x36; 64];
    let mut outer_pad = [0x5c; 64];
    for (index, key) in secret.iter().copied().enumerate() {
        inner_pad[index] ^= key;
        outer_pad[index] ^= key;
    }
    let mut hash = Sha256::new();
    hash.update(inner_pad);
    hash.update(MAGIC);
    hash.update(role);
    hash.update(client_nonce);
    hash.update(server_nonce);
    let inner = hash.finalize_reset();
    hash.update(outer_pad);
    hash.update(inner);
    hash.finalize().into()
}

fn same_proof(left: &[u8; 32], right: &[u8; 32]) -> bool {
    left.iter()
        .zip(right)
        .fold(0, |different, (a, b)| different | (a ^ b))
        == 0
}

#[cfg(test)]
mod tests {
    use super::*;
    use anyhow::bail;
    use std::sync::atomic::AtomicUsize;

    fn primary(root: &Path) -> Result<LocalPeer> {
        match start(root, Vec::new())? {
            StartPeer::Primary(peer) => Ok(peer),
            StartPeer::Forwarded(_) => bail!("Expected to become primary"),
        }
    }

    fn received(peer: &LocalPeer) -> Result<PeerRequest> {
        let deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < deadline {
            if let Some(request) = peer.try_recv() {
                return Ok(request);
            }
            thread::sleep(POLL);
        }
        bail!("Did not receive the forwarded arguments");
    }

    #[test]
    fn forwards_typed_arguments_from_the_same_canonical_root_and_reports_status() -> Result<()> {
        let root = tempfile::tempdir()?;
        let peer = primary(root.path())?;
        let wakes = Arc::new(AtomicUsize::new(0));
        let queue_wakes = wakes.clone();
        peer.set_waker(move || {
            queue_wakes.fetch_add(1, Ordering::Relaxed);
        });
        let input = vec![
            "--import".into(),
            "relative/Archive test 火.zip".into(),
            "--show".into(),
        ];
        let expected = input.clone();
        let alias = root.path().join(".");
        let sender = thread::spawn(move || start(&alias, input));
        let request = received(&peer)?;
        assert_eq!(request.argv(), expected);
        assert_eq!(request.working_dir(), env::current_dir()?);
        request.reply(23);
        let result = sender.join().expect("secondary completed")?;
        assert!(matches!(result, StartPeer::Forwarded(23)));
        assert_eq!(wakes.load(Ordering::Relaxed), 2);
        Ok(())
    }

    #[test]
    fn waits_for_the_primary_to_publish_its_endpoint() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let root = directory.path().canonicalize()?;
        let lock = File::create(root.join(LOCK))?;
        lock.lock()?;
        let secondary_root = root.clone();
        let sender = thread::spawn(move || start(&secondary_root, vec!["--show-window".into()]));
        thread::sleep(POLL * 4);
        let peer = become_primary(lock, root.join(ENDPOINT))?;
        let request = received(&peer)?;
        assert_eq!(request.argv(), [OsString::from("--show-window")]);
        request.reply(0);
        assert!(matches!(
            sender.join().expect("secondary completed")?,
            StartPeer::Forwarded(0)
        ));
        Ok(())
    }

    #[test]
    fn owns_different_roots_independently_and_restarts_after_a_stale_endpoint() -> Result<()> {
        let first = tempfile::tempdir()?;
        let second = tempfile::tempdir()?;
        let peer = primary(first.path())?;
        let independent = primary(second.path())?;
        assert!(second.path().join(ENDPOINT).is_file());
        let old = read_endpoint(&first.path().join(ENDPOINT))?;
        drop(peer);
        assert!(!first.path().join(ENDPOINT).exists());
        assert!(first.path().join(LOCK).is_file());
        publish_endpoint(&first.path().join(ENDPOINT), &old)?;
        let restarted = primary(first.path())?;
        let current = read_endpoint(&first.path().join(ENDPOINT))?;
        assert!(old.secret != current.secret);
        assert!(restarted.try_recv().is_none());
        assert!(independent.try_recv().is_none());
        Ok(())
    }

    #[test]
    fn refuses_unauthenticated_and_oversized_requests() -> Result<()> {
        let root = tempfile::tempdir()?;
        let peer = primary(root.path())?;
        let endpoint = read_endpoint(&root.path().join(ENDPOINT))?;
        let wrong = Endpoint {
            port: endpoint.port,
            secret: [0; 32],
        };
        assert!(connect(&wrong, Instant::now() + FRAME_TIMEOUT).is_err());

        let mut socket = connect(&endpoint, Instant::now() + FRAME_TIMEOUT)?;
        socket.write_all(&((MAX_REQUEST + 1) as u32).to_be_bytes())?;
        let mut bytes = [0; 4];
        assert!(socket.read_exact(&mut bytes).is_err());
        assert!(peer.try_recv().is_none());
        Ok(())
    }

    #[test]
    fn refuses_nonregular_lock_or_endpoint_paths() -> Result<()> {
        for entry in [LOCK, ENDPOINT] {
            let root = tempfile::tempdir()?;
            fs::create_dir(root.path().join(entry))?;
            assert!(start(root.path(), Vec::new()).is_err());
        }
        Ok(())
    }

    #[test]
    fn updater_lock_is_exclusive_and_does_not_publish_an_endpoint() -> Result<()> {
        let root = tempfile::tempdir()?;
        let lock = lock_for_update(root.path())?;
        assert!(lock_for_update(root.path()).is_err());
        assert!(!root.path().join(ENDPOINT).exists());
        drop(lock);
        let peer = primary(root.path())?;
        assert!(lock_for_update(root.path()).is_err());
        assert!(root.path().join(ENDPOINT).exists());
        drop(peer);
        assert!(lock_for_update(root.path()).is_ok());
        Ok(())
    }

    #[test]
    fn expired_requests_are_discarded_before_dispatch() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let (outbox, inbox) = mpsc::sync_channel(1);
        let (response, result) = mpsc::channel();
        let peer = LocalPeer {
            _lock: tempfile::tempfile()?,
            endpoint_path: directory.path().join(ENDPOINT),
            control: Arc::new(Control::default()),
            inbox,
            shutdown: None,
            worker: None,
        };
        assert!(
            outbox
                .try_send(PeerRequest {
                    args: vec!["--show-window".into()],
                    working_dir: directory.path().to_owned(),
                    response,
                    deadline: Instant::now(),
                })
                .is_ok()
        );
        assert!(peer.try_recv().is_none());
        assert_eq!(result.try_recv()?, 1);
        Ok(())
    }

    #[test]
    fn preserves_a_buffered_status_when_the_primary_is_closing() -> Result<()> {
        let control = Control::default();
        control.stop.store(true, Ordering::Release);
        let (respond, response) = mpsc::channel();
        respond.send(23)?;
        assert_eq!(
            wait_for_reply(&response, &control, Instant::now() + REPLY_TIMEOUT),
            23
        );
        Ok(())
    }
}
