//! Shared test helpers: ports of the Go `chatgpt_test.go` /
//! `login_test.go` helpers (`useTempCredentials`, `writeCredentials`,
//! `saveWithFileLockForTests`, `requireOSFileLock`, `startFakeIssuer`,
//! `fakeBrowser`, `triggerCallbackAsync`, `gatedCloseListener`) plus the
//! tiny threaded issuer server that stands in for Go's `httptest.NewServer`
//! when a test needs blocking handlers or client-disconnect detection.

use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use ruagent_core::Context;
use tempfile::TempDir;
use tokio::sync::MutexGuard;

use super::lock::{self, StoreFileLockMode};
use super::seams::{self, BrowserOpener, CallbackListener, CallbackListenerFactory};
use super::store::{self, Credentials};
use super::store::CLIENT_ID;

/// Callback query mutator shared by `fake_browser`/`trigger_callback`
/// (Go `triggerCallbackAsync`'s mutate closure).
pub(crate) type QueryMutator = Arc<dyn Fn(&mut HashMap<String, String>) + Send + Sync>;

/// Go `useTempCredentials`: point credential storage at a temp file and
/// hold the crate-wide test lock for the whole test. Go's `go test` runs
/// sequentially; Rust tests run in parallel and every seam here is
/// process-global, so all credential/seam tests serialise on
/// `crate::test_lock` (the guard is held inside this struct until drop).
pub(crate) struct TempCreds {
    pub path: PathBuf,
    /// Kept alive so the temp dir outlives the test; never read.
    _dir: TempDir,
    restore: Box<dyn Fn() + Send + Sync>,
    _guard: Option<MutexGuard<'static, ()>>,
}

impl TempCreds {
    /// Acquire `crate::test_lock` and install the temp credentials path.
    pub async fn new() -> TempCreds {
        let guard = crate::test_lock::lock().await;
        TempCreds::with_guard(guard)
    }

    /// For tests that already hold the crate-wide lock (they install more
    /// seams than credentials alone; tokio mutexes are not re-entrant).
    pub fn with_guard(guard: MutexGuard<'static, ()>) -> TempCreds {
        let dir = TempDir::new().expect("tempdir");
        let path = dir.path().join("chatgpt-auth.json");
        let restore = seams::set_credentials_path_for_tests(&path);
        TempCreds {
            path,
            _dir: dir,
            restore,
            _guard: Some(guard),
        }
    }

    /// Go `writeCredentials`.
    pub async fn write(&self, creds: &Credentials) {
        store::save(creds).await.expect("write credentials");
    }
}

impl Drop for TempCreds {
    fn drop(&mut self) {
        // Restore while the test-lock guard is still held (fields drop in
        // declaration order: restore runs before _guard).
        (self.restore)();
    }
}

/// Go `saveWithFileLockForTests`: save under the cross-process file lock,
/// simulating a second process writing the credentials file.
pub(crate) async fn save_with_file_lock_for_tests(creds: &Credentials) {
    let path = store::credentials_path().expect("credentials path override");
    let held = lock::acquire_store_file_lock(&Context::background(), &path)
        .await
        .expect("file lock");
    store::save(creds).await.expect("save with file lock");
    drop(held);
}

/// Go `requireOSFileLock`: skip when the OS-enforced cross-process lock is
/// unavailable on this platform.
pub(crate) fn os_file_lock_available() -> bool {
    seams::active_file_lock_mode() == StoreFileLockMode::Os
}

/// Stack of seam restore closures, restored in reverse order on drop —
/// Go's accumulated `t.Cleanup(restore)` calls. Declared after the
/// [`TempCreds`] guard so restores run while the crate-wide test lock is
/// still held (locals drop in reverse declaration order).
#[derive(Default)]
pub(crate) struct SeamStack(Vec<Box<dyn Fn() + Send + Sync>>);

impl SeamStack {
    pub fn push(&mut self, restore: Box<dyn Fn() + Send + Sync>) {
        self.0.push(restore);
    }
}

impl Drop for SeamStack {
    fn drop(&mut self) {
        for restore in self.0.drain(..).rev() {
            restore();
        }
    }
}

/// Go `context.WithTimeout(parent, d)`: a context whose token cancels on a
/// background thread after `dur`. Used as the 10s safety net around the
/// interactive login tests.
pub(crate) fn timeout_context(dur: Duration) -> Context {
    let ctx = Context::background();
    let token = ctx.cancel.clone();
    std::thread::spawn(move || {
        std::thread::sleep(dur);
        token.cancel();
    });
    ctx
}

/// Go `<-session.settled` with a deadline: resolves once the session has
/// settled (whether before or after the call — the watch channel never
/// misses a settle, like Go's closed channels).
pub(crate) async fn wait_settled(
    session: &super::login::LoginSession,
    timeout: Duration,
) -> bool {
    let mut rx = session.settled_signal();
    if *rx.borrow_and_update() {
        return true;
    }
    matches!(
        tokio::time::timeout(timeout, rx.changed()).await,
        Ok(Ok(()))
    )
}

/// Await a [`trigger_callback`] handle without blocking a runtime worker
/// (Go's `<-cbDone`).
pub(crate) async fn join_callback(
    handle: std::thread::JoinHandle<std::io::Result<(u16, String)>>,
) -> std::io::Result<(u16, String)> {
    tokio::task::spawn_blocking(move || handle.join().expect("callback thread panicked"))
        .await
        .expect("callback join task")
}

// --- issuer server (stands in for httptest.NewServer) -----------------------

/// A parsed issuer request handed to the test handler.
pub(crate) struct IssuerRequest {
    pub path: String,
    pub content_type: String,
    pub body: String,
}

/// The issuer response the handler returns.
pub(crate) struct IssuerResponse {
    pub status: u16,
    pub body: String,
}

/// The handler runs on its own thread per connection (like Go's
/// per-request goroutines): it may block on gates and probe the stream for
/// client disconnects. While the client is still connected a probe read
/// times out (`ErrWouldBlock`); when the client goes away the read returns
/// `Ok(0)` — Go's `r.Context().Done()`.
type IssuerHandler =
    Arc<dyn Fn(IssuerRequest, &mut std::net::TcpStream) -> IssuerResponse + Send + Sync>;

/// Port of Go's `httptest.NewServer` for the OAuth issuer: a tiny threaded
/// HTTP/1.1 server on an ephemeral loopback port.
pub(crate) struct IssuerServer {
    addr: String,
    shutdown: Arc<AtomicBool>,
    accept: Option<std::thread::JoinHandle<()>>,
}

impl IssuerServer {
    pub fn start(handler: IssuerHandler) -> IssuerServer {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind issuer");
        let addr = listener.local_addr().expect("issuer addr").to_string();
        listener.set_nonblocking(true).expect("nonblocking issuer");
        let shutdown = Arc::new(AtomicBool::new(false));
        let flag = Arc::downgrade(&shutdown);
        let accept = std::thread::spawn(move || {
            let shutdown = match flag.upgrade() {
                Some(shutdown) => shutdown,
                None => return,
            };
            loop {
                if shutdown.load(Ordering::SeqCst) {
                    return;
                }
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        let handler = Arc::clone(&handler);
                        std::thread::spawn(move || {
                            let Some(request) = read_issuer_request(&mut stream) else {
                                return;
                            };
                            let response = handler(request, &mut stream);
                            let _ = write_issuer_response(&mut stream, &response);
                            let _ = stream.flush();
                            let _ = stream.shutdown(std::net::Shutdown::Write);
                        });
                    }
                    Err(e)
                        if e.kind() == std::io::ErrorKind::WouldBlock
                            || e.kind() == std::io::ErrorKind::Interrupted =>
                    {
                        std::thread::sleep(Duration::from_millis(2));
                    }
                    Err(_) => return,
                }
            }
        });
        IssuerServer {
            addr,
            shutdown,
            accept: Some(accept),
        }
    }

    pub fn uri(&self) -> String {
        format!("http://{}", self.addr)
    }

    /// Go `issuer.URL` split into scheme/host:port for the seam override.
    #[allow(dead_code)] // Parity helper; consumed by later chatgpt_test ports.
    pub fn base(&self) -> String {
        self.uri()
    }

    #[allow(dead_code)] // Parity helper; consumed by later chatgpt_test ports.
    pub fn addr(&self) -> &str {
        &self.addr
    }
}

impl Drop for IssuerServer {
    fn drop(&mut self) {
        self.shutdown.store(true, Ordering::SeqCst);
        if let Some(accept) = self.accept.take() {
            let _ = accept.join();
        }
    }
}

fn read_issuer_request(stream: &mut std::net::TcpStream) -> Option<IssuerRequest> {
    stream.set_read_timeout(None).ok();
    let mut head: Vec<u8> = Vec::new();
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    loop {
        if head.ends_with(b"\r\n\r\n") || head.ends_with(b"\n\n") {
            break;
        }
        if std::time::Instant::now() > deadline || head.len() > 64 * 1024 {
            return None;
        }
        let mut byte = [0u8; 1];
        match stream.read(&mut byte) {
            Ok(0) => return None,
            Ok(_) => head.push(byte[0]),
            Err(_) => return None,
        }
    }
    let head_text = String::from_utf8_lossy(&head).into_owned();
    let mut lines = head_text.lines();
    let request_line = lines.next()?;
    let mut parts = request_line.split_whitespace();
    let _method = parts.next()?;
    let path = parts.next()?.to_string();

    let mut content_type = String::new();
    let mut content_length = 0usize;
    for line in lines {
        let Some((name, value)) = line.split_once(':') else {
            continue;
        };
        let value = value.trim();
        if name.eq_ignore_ascii_case("content-type") {
            content_type = value.to_string();
        } else if name.eq_ignore_ascii_case("content-length") {
            content_length = value.parse().unwrap_or(0);
        }
    }

    let mut body = vec![0u8; content_length];
    stream.read_exact(&mut body).ok()?;

    // Handler phase: probe client disconnects with a short timeout.
    stream
        .set_read_timeout(Some(Duration::from_millis(50)))
        .ok();
    Some(IssuerRequest {
        path,
        content_type,
        body: String::from_utf8_lossy(&body).into_owned(),
    })
}

fn write_issuer_response(
    stream: &mut std::net::TcpStream,
    response: &IssuerResponse,
) -> std::io::Result<()> {
    let reason = match response.status {
        200 => "OK",
        400 => "Bad Request",
        500 => "Internal Server Error",
        _ => "Status",
    };
    write!(
        stream,
        "HTTP/1.1 {} {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
        response.status,
        reason,
        response.body.len(),
        response.body,
    )
}

// --- fake issuer -------------------------------------------------------------

/// Go `startFakeIssuer`: serves the `/oauth/token` authorization-code
/// exchange and records the form it received.
pub(crate) struct FakeIssuer {
    server: IssuerServer,
    form: Arc<Mutex<Option<HashMap<String, String>>>>,
}

impl FakeIssuer {
    pub fn start(access_token: &str, id_token: &str) -> FakeIssuer {
        let form: Arc<Mutex<Option<HashMap<String, String>>>> = Arc::new(Mutex::new(None));
        let slot = Arc::clone(&form);
        let access = access_token.to_string();
        let id = id_token.to_string();
        let server = IssuerServer::start(Arc::new(move |request, _stream| {
            // Go: assert.Equal(t, "/oauth/token", r.URL.Path)
            assert_eq!(request.path, "/oauth/token");
            *slot.lock().unwrap_or_else(|e| e.into_inner()) = Some(parse_form(&request.body));
            let body = serde_json::json!({
                "access_token": access,
                "refresh_token": "refresh-1",
                "id_token": id,
                "expires_in": 3600,
            });
            IssuerResponse {
                status: 200,
                body: body.to_string(),
            }
        }));
        FakeIssuer { server, form }
    }

    pub fn uri(&self) -> String {
        self.server.uri()
    }

    /// Go `gotForm.Get(key)`: the captured exchange form; panics when the
    /// exchange never arrived or the key is absent.
    pub fn get(&self, key: &str) -> String {
        self.form
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .and_then(|form| form.get(key).cloned())
            .unwrap_or_else(|| panic!("issuer form missing key {key:?}"))
    }
}

// --- query / form helpers ------------------------------------------------------

/// Parse an authorization URL into its (percent-decoded) query parameters.
pub(crate) fn parse_query(url: &str) -> HashMap<String, String> {
    let parsed = url::Url::parse(url).expect("valid auth URL");
    parsed
        .query_pairs()
        .map(|(key, value)| (key.into_owned(), value.into_owned()))
        .collect()
}

/// Percent-encoding for query values (Go `url.Values.Encode`: unreserved
/// characters stay literal, everything else is `%XX`, keys sorted).
pub(crate) fn form_encode(params: &HashMap<String, String>) -> String {
    let mut keys: Vec<&String> = params.keys().collect();
    keys.sort();
    let mut out = String::new();
    for (index, key) in keys.iter().enumerate() {
        if index > 0 {
            out.push('&');
        }
        out.push_str(&percent_encode(key));
        out.push('=');
        out.push_str(&percent_encode(&params[*key]));
    }
    out
}

fn percent_encode(value: &str) -> String {
    let mut out = String::new();
    for byte in value.as_bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(*byte as char)
            }
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

/// Percent-decoding for form bodies and query values.
pub(crate) fn parse_form(body: &str) -> HashMap<String, String> {
    let mut params = HashMap::new();
    for pair in body.split('&') {
        if pair.is_empty() {
            continue;
        }
        let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
        params.insert(percent_decode(key), percent_decode(value));
    }
    params
}

fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        match bytes[index] {
            b'%' if index + 3 <= bytes.len() => {
                if let Ok(hex) = std::str::from_utf8(&bytes[index + 1..index + 3]) {
                    if let Ok(byte) = u8::from_str_radix(hex, 16) {
                        out.push(byte);
                        index += 3;
                        continue;
                    }
                }
                out.push(b'%');
                index += 1;
            }
            b'+' => {
                out.push(b' ');
                index += 1;
            }
            byte => {
                out.push(byte);
                index += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// The callback URL for an authorization URL with the given mutations
/// applied (Go `fakeBrowser` / `triggerCallbackAsync` query building).
pub(crate) fn callback_url(
    auth_url: &str,
    mutate: Option<&QueryMutator>,
) -> String {
    let query = parse_query(auth_url);
    let mut callback: HashMap<String, String> = HashMap::new();
    callback.insert("code".to_string(), "auth-code-1".to_string());
    callback.insert(
        "state".to_string(),
        query.get("state").cloned().unwrap_or_default(),
    );
    if let Some(mutate) = mutate {
        mutate(&mut callback);
    }
    let redirect = query.get("redirect_uri").cloned().unwrap_or_default();
    format!("{redirect}?{}", form_encode(&callback))
}

/// Minimal HTTP/1.1 GET: connect, send, read the whole response (the
/// callback server closes the connection after each response). Stands in
/// for Go's `http.DefaultClient.Do`.
pub(crate) fn http_get(url: &str) -> std::io::Result<(u16, String)> {
    let parsed = url::Url::parse(url).map_err(|e| {
        std::io::Error::new(std::io::ErrorKind::InvalidInput, e.to_string())
    })?;
    let host = parsed
        .host_str()
        .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::InvalidInput, "no host"))?
        .to_string();
    let port = parsed.port_or_known_default().ok_or_else(|| {
        std::io::Error::new(std::io::ErrorKind::InvalidInput, "no port")
    })?;
    let mut stream = std::net::TcpStream::connect((host.as_str(), port))?;
    let target = match parsed.query() {
        Some(query) => format!("{}?{query}", parsed.path()),
        None => parsed.path().to_string(),
    };
    write!(
        stream,
        "GET {target} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\r\n"
    )?;
    stream.flush()?;
    let mut response = Vec::new();
    stream.read_to_end(&mut response)?;
    let text = String::from_utf8_lossy(&response).into_owned();
    let (head, body) = text.split_once("\r\n\r\n").unwrap_or((text.as_str(), ""));
    let status = head
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|code| code.parse::<u16>().ok())
        .ok_or_else(|| {
            std::io::Error::new(std::io::ErrorKind::InvalidData, "no status line")
        })?;
    Ok((status, body.to_string()))
}

/// Go `fakeBrowser`: simulates the user completing the IdP flow — it parses
/// the authorization URL the agent would open, asserts the authorize
/// parameters, and immediately calls the localhost callback back on a
/// separate thread (like the real redirect).
pub(crate) fn fake_browser(
    mutate: Option<QueryMutator>,
) -> BrowserOpener {
    Arc::new(move |_ctx, auth_url| {
        let query = parse_query(auth_url);
        let get = |key: &str| query.get(key).map(String::as_str).unwrap_or("");
        assert_eq!(get("response_type"), "code");
        assert_eq!(get("client_id"), CLIENT_ID);
        assert_eq!(get("code_challenge_method"), "S256");
        assert!(!get("code_challenge").is_empty());
        assert_eq!(get("scope"), "openid profile email offline_access");
        assert_eq!(get("codex_cli_simplified_flow"), "true");
        assert_eq!(get("originator"), super::ORIGINATOR);

        let url = callback_url(auth_url, mutate.as_ref());
        // The redirect happens on a separate "browser" flow, not on the
        // task that opened the URL.
        std::thread::spawn(move || {
            let _ = http_get(&url);
        });
        Ok(())
    })
}

/// Go `triggerCallbackAsync`: fire the browser callback on its own thread;
/// the returned handle completes once the response has been read (Go's
/// `done` channel).
pub(crate) fn trigger_callback(
    auth_url: &str,
    mutate: Option<QueryMutator>,
) -> std::thread::JoinHandle<std::io::Result<(u16, String)>> {
    let url = callback_url(auth_url, mutate.as_ref());
    std::thread::spawn(move || http_get(&url))
}

// --- handler / hook gate -----------------------------------------------------

/// Go `chan struct{}` gating pair shared by issuer handlers and the
/// `onBefore*`/`onAfter*` session hooks: `entered` fires when the gated
/// phase begins, `release` lets it proceed. Handlers can additionally
/// observe client disconnects (Go `r.Context().Done()`) through
/// [`Gate::wait_release`].
pub(crate) struct Gate {
    entered_tx: std::sync::mpsc::Sender<()>,
    entered_rx: Mutex<Option<std::sync::mpsc::Receiver<()>>>,
    release_tx: std::sync::mpsc::Sender<()>,
    release_rx: Mutex<std::sync::mpsc::Receiver<()>>,
}

impl Gate {
    pub fn new() -> Gate {
        let (entered_tx, entered_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        Gate {
            entered_tx,
            entered_rx: Mutex::new(Some(entered_rx)),
            release_tx,
            release_rx: Mutex::new(release_rx),
        }
    }

    /// Handler side: signal that the gated phase was entered.
    pub fn entered(&self) {
        let _ = self.entered_tx.send(());
    }

    /// Test side: wait (5s budget like the Go tests' `select` + `t.Fatal`)
    /// until the gated phase was entered.
    pub fn wait_entered(&self) {
        let rx = self
            .entered_rx
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
            .expect("entered receiver taken once");
        rx.recv_timeout(Duration::from_secs(5))
            .expect("gated phase entered within 5s");
    }

    /// Test side: release the gated phase (idempotent; extra releases are
    /// no-ops because the handler stops waiting after the first).
    pub fn release(&self) {
        let _ = self.release_tx.send(());
    }

    /// Hook side: block until released (no stream to probe).
    pub fn wait_release_blocking(&self) {
        let rx = self
            .release_rx
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let _ = rx.recv();
    }

    /// Handler side: block until released or the client disconnects (Go
    /// `select { case <-release: case <-r.Context().Done(): }`). Returns
    /// `true` when released. The stream read timeout (50ms, set by
    /// [`IssuerServer`]) bounds each disconnect probe.
    pub fn wait_release(&self, stream: &mut std::net::TcpStream) -> bool {
        loop {
            {
                let rx = self
                    .release_rx
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                match rx.recv_timeout(Duration::from_millis(50)) {
                    Ok(()) => return true,
                    Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
                    Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => return false,
                }
            }
            let mut byte = [0u8; 1];
            match stream.read(&mut byte) {
                // Client gone: Go's r.Context().Done().
                Ok(0) => return false,
                Ok(_) => {}
                Err(e)
                    if matches!(
                        e.kind(),
                        std::io::ErrorKind::WouldBlock
                            | std::io::ErrorKind::TimedOut
                            | std::io::ErrorKind::Interrupted
                    ) => {}
                Err(_) => return false,
            }
        }
    }
}

// --- gated close listener ------------------------------------------------------

/// Shared state of a [`GatedListener`]: entered/release channels plus the
/// call/finish counters the `onceCloseListener` tests assert on.
pub(crate) struct GatedState {
    entered: std::sync::mpsc::Sender<()>,
    entered_rx: Mutex<Option<std::sync::mpsc::Receiver<()>>>,
    release: std::sync::mpsc::Sender<()>,
    release_rx: Mutex<Option<std::sync::mpsc::Receiver<()>>>,
    calls: AtomicI32,
    finished: AtomicBool,
    close_err: Mutex<Option<std::io::Error>>,
}

impl GatedState {
    pub fn new(close_err: Option<std::io::Error>) -> Arc<GatedState> {
        let (entered_tx, entered_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        Arc::new(GatedState {
            entered: entered_tx,
            entered_rx: Mutex::new(Some(entered_rx)),
            release: release_tx,
            release_rx: Mutex::new(Some(release_rx)),
            calls: AtomicI32::new(0),
            finished: AtomicBool::new(false),
            close_err: Mutex::new(close_err),
        })
    }

    /// Wait until the underlying Close is entered (5s budget like the Go
    /// tests' `select` + `t.Fatal`).
    pub fn wait_entered(&self) {
        let rx = self
            .entered_rx
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
            .expect("entered receiver taken once");
        rx.recv_timeout(Duration::from_secs(5))
            .expect("first Close entered underlying listener Close");
    }

    pub fn release(&self) {
        let _ = self.release.send(());
    }

    pub fn calls(&self) -> i32 {
        self.calls.load(Ordering::SeqCst)
    }

    pub fn finished(&self) -> bool {
        self.finished.load(Ordering::SeqCst)
    }
}

/// Go `gatedCloseListener`: wraps a listener so the first `close` signals
/// entry, blocks until released, then performs (and records) the underlying
/// close; concurrent calls race ahead with a closed-listener error like
/// `net.ErrClosed`.
pub(crate) struct GatedListener {
    inner: Arc<dyn CallbackListener>,
    state: Arc<GatedState>,
}

impl GatedListener {
    pub fn new(inner: Arc<dyn CallbackListener>, state: Arc<GatedState>) -> Arc<GatedListener> {
        Arc::new(GatedListener { inner, state })
    }

    #[allow(dead_code)] // Parity accessor; tests hold the state Arc directly.
    pub fn state(&self) -> &Arc<GatedState> {
        &self.state
    }
}

impl CallbackListener for GatedListener {
    fn accept(&self) -> std::io::Result<std::net::TcpStream> {
        self.inner.accept()
    }

    fn local_addr(&self) -> std::io::Result<String> {
        self.inner.local_addr()
    }

    fn close(&self) -> std::io::Result<()> {
        if self.state.calls.fetch_add(1, Ordering::SeqCst) == 0 {
            let _ = self.state.entered.send(());
            let rx = self
                .state
                .release_rx
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .take();
            if let Some(rx) = rx {
                let _ = rx.recv();
            }
            let result = self.inner.close();
            self.state.finished.store(true, Ordering::SeqCst);
            let configured = self
                .state
                .close_err
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .take();
            if let Some(err) = configured {
                return Err(std::io::Error::new(err.kind(), err.to_string()));
            }
            return result;
        }
        // Simulate a raw listener whose concurrent Close races ahead with
        // net.ErrClosed while the first Close is still closing the socket.
        Err(std::io::Error::new(
            std::io::ErrorKind::NotConnected,
            "use of closed listener",
        ))
    }
}

/// Go `setCallbackListenerForTests(func(...) { raw, _ := Listen(...);\n\return newGatedCloseListener(raw, nil) })`:
/// every bound listener comes back gated through `state`.
pub(crate) fn gated_listener_factory(state: Arc<GatedState>) -> CallbackListenerFactory {
    Arc::new(move |_ctx, _network, addr| {
        let raw = TcpListener::bind(addr)?;
        let listener = super::login::ProductionListener::new(raw);
        Ok(GatedListener::new(Arc::new(listener), Arc::clone(&state)))
    })
}
