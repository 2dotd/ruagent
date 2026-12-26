//! Test seams mirroring the Go package-level seam variables
//! (`authBaseURL`, `callbackAddr`, `pathOverride`, `activeFileLockMode`,
//! `onBeforePersistRefresh`, `onBeforeRemoveCredentials`,
//! `onFileLockContended`, `openBrowser`, `listenCallback` from
//! `pkg/chatgpt/seams_test.go` and friends).
//!
//! Every setter returns a restore closure (Go's `restore func()`) and every
//! test that calls a setter must hold `crate::test_lock` so parallel Rust
//! tests serialise like Go's sequential `go test` runs.

use std::io;
use std::path::PathBuf;
use std::sync::{Arc, OnceLock, RwLock};

use ruagent_core::Context;

use super::error::Error;
use super::lock::{DEFAULT_FILE_LOCK_MODE, StoreFileLockMode};

/// Go `authBaseURL`: the OAuth issuer. Variable so tests can point the flow
/// at a local test server.
const DEFAULT_AUTH_BASE_URL: &str = "https://auth.openai.com";

/// Go `callbackAddr`: a variable so tests can bind an ephemeral port.
const DEFAULT_CALLBACK_ADDR: &str = "127.0.0.1:1455";

fn cell<T>(init: &'static OnceLock<RwLock<T>>, value: T) -> &'static RwLock<T> {
    init.get_or_init(|| RwLock::new(value))
}

/// Generic seam setter: installs `value`, returns a closure that restores
/// the previous value exactly once (idempotent, like Go's `restore func()`).
/// Used by the test-only credential path seam; kept compiled in all targets
/// so cross-crate test builds (e.g. `cmd/root/doctor`) can reach it.
fn install<T: Send + Sync + 'static>(
    lock: &'static RwLock<T>,
    value: T,
) -> Box<dyn Fn() + Send + Sync> {
    let prev = {
        let mut guard = lock.write().unwrap_or_else(|e| e.into_inner());
        std::mem::replace(&mut *guard, value)
    };
    let state = std::sync::Mutex::new(vec![prev]);
    Box::new(move || {
        if let Ok(mut guard) = state.lock() {
            if let Some(prev) = guard.pop() {
                *lock.write().unwrap_or_else(|e| e.into_inner()) = prev;
            }
        }
    })
}

// --- authBaseURL -----------------------------------------------------------

static AUTH_BASE_URL: OnceLock<RwLock<String>> = OnceLock::new();

fn auth_base_url_lock() -> &'static RwLock<String> {
    cell(&AUTH_BASE_URL, DEFAULT_AUTH_BASE_URL.to_string())
}

/// Go `setAuthBaseURLForTests`.
#[cfg(test)]
pub fn set_auth_base_url_for_tests(url: &str) -> Box<dyn Fn() + Send + Sync> {
    install(auth_base_url_lock(), url.to_string())
}

/// Go reads `authBaseURL` directly; production value is the OpenAI issuer.
pub fn auth_base_url() -> String {
    auth_base_url_lock()
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
}

// --- callbackAddr ------------------------------------------------------------

static CALLBACK_ADDR: OnceLock<RwLock<String>> = OnceLock::new();

fn callback_addr_lock() -> &'static RwLock<String> {
    cell(&CALLBACK_ADDR, DEFAULT_CALLBACK_ADDR.to_string())
}

/// Go `setCallbackAddrForTests`.
#[cfg(test)]
pub fn set_callback_addr_for_tests(addr: &str) -> Box<dyn Fn() + Send + Sync> {
    install(callback_addr_lock(), addr.to_string())
}

/// Go reads `callbackAddr` directly.
pub fn callback_addr() -> String {
    callback_addr_lock()
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
}

// --- pathOverride ------------------------------------------------------------

static PATH_OVERRIDE: OnceLock<RwLock<Option<PathBuf>>> = OnceLock::new();

fn path_override_lock() -> &'static RwLock<Option<PathBuf>> {
    cell(&PATH_OVERRIDE, None)
}

/// Go `SetCredentialsPathForTests`: points credential storage at `path` and
/// returns a restore function. Without an override, credential operations
/// under `cargo test` behave as "not signed in" so the developer's real
/// login is never read, refreshed over the network, or overwritten by tests
/// (Go's `testing.Testing()` guard; see `store::credentials_path`).
///
/// Go panics when called outside `go test`; Rust has no equivalent runtime
/// check, so this stays exported (crates outside `chatgpt` need it from
/// their own test builds, e.g. `cmd/root/doctor`) and is documented
/// test-only.
pub fn set_credentials_path_for_tests(path: impl Into<PathBuf>) -> Box<dyn Fn() + Send + Sync> {
    install(path_override_lock(), Some(path.into()))
}

/// Go `pathOverride.Load()`.
pub fn credentials_path_override() -> Option<PathBuf> {
    path_override_lock()
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
}

// --- activeFileLockMode ------------------------------------------------------

static FILE_LOCK_MODE: OnceLock<RwLock<StoreFileLockMode>> = OnceLock::new();

fn file_lock_mode_lock() -> &'static RwLock<StoreFileLockMode> {
    cell(&FILE_LOCK_MODE, DEFAULT_FILE_LOCK_MODE)
}

/// Go `setFileLockModeForTests`.
#[cfg(test)]
pub fn set_file_lock_mode_for_tests(mode: StoreFileLockMode) -> Box<dyn Fn() + Send + Sync> {
    install(file_lock_mode_lock(), mode)
}

/// Go reads `activeFileLockMode` directly.
pub fn active_file_lock_mode() -> StoreFileLockMode {
    *file_lock_mode_lock()
        .read()
        .unwrap_or_else(|e| e.into_inner())
}

// --- openBrowser / listenCallback -------------------------------------------

/// Go `openBrowser = browser.Open`: seam for tests; production opens the
/// system browser.
pub type BrowserOpener = Arc<dyn Fn(&Context, &str) -> Result<(), Error> + Send + Sync>;

/// Go `net.Listener` surface used by the login callback server. A trait
/// object (rather than a concrete `std::net::TcpListener`) so tests can wrap
/// the listener exactly like Go's `gatedCloseListener` wraps the raw one.
pub trait CallbackListener: Send + Sync {
    /// Go `net.Listener.Accept` (blocking).
    fn accept(&self) -> io::Result<std::net::TcpStream>;
    /// Go `net.Listener.Addr().String()`.
    fn local_addr(&self) -> io::Result<String>;
    /// Go `net.Listener.Close`: releases the port. Synchronous.
    fn close(&self) -> io::Result<()>;
}

/// Go `listenCallback = (&net.ListenConfig{}).Listen`: seam for tests;
/// production binds a TCP listener on `callbackAddr`.
pub type CallbackListenerFactory =
    Arc<dyn Fn(&Context, &str, &str) -> io::Result<Arc<dyn CallbackListener>> + Send + Sync>;

fn production_open_browser(ctx: &Context, url: &str) -> Result<(), Error> {
    super::browser::open_browser(ctx, url)
}

fn production_listen_callback(
    _ctx: &Context,
    _network: &str,
    addr: &str,
) -> io::Result<Arc<dyn CallbackListener>> {
    let raw = std::net::TcpListener::bind(addr)?;
    Ok(Arc::new(super::login::ProductionListener::new(raw)))
}

static OPEN_BROWSER: OnceLock<RwLock<Option<BrowserOpener>>> = OnceLock::new();
static LISTEN_CALLBACK: OnceLock<RwLock<Option<CallbackListenerFactory>>> = OnceLock::new();

fn opener_lock() -> &'static RwLock<Option<BrowserOpener>> {
    hook_lock(&OPEN_BROWSER)
}

fn listener_lock() -> &'static RwLock<Option<CallbackListenerFactory>> {
    hook_lock(&LISTEN_CALLBACK)
}

/// Go `setBrowserOpenerForTests`.
#[cfg(test)]
pub fn set_browser_opener_for_tests(
    opener: BrowserOpener,
) -> Box<dyn Fn() + Send + Sync> {
    install(opener_lock(), Some(opener))
}

/// Go `setCallbackListenerForTests`.
#[cfg(test)]
pub fn set_callback_listener_for_tests(
    listener: CallbackListenerFactory,
) -> Box<dyn Fn() + Send + Sync> {
    install(listener_lock(), Some(listener))
}

/// Resolves the browser opener seam (Go `openBrowser(ctx, s.AuthURL)`).
pub fn open_browser(ctx: &Context, url: &str) -> Result<(), Error> {
    let opener = opener_lock()
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    match opener {
        Some(opener) => opener(ctx, url),
        None => production_open_browser(ctx, url),
    }
}

/// Resolves the callback listener seam (Go `listenCallback(ctx, "tcp",
/// callbackAddr)`).
pub fn listen_callback(
    ctx: &Context,
    network: &str,
    addr: &str,
) -> io::Result<Arc<dyn CallbackListener>> {
    let factory = listener_lock()
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    match factory {
        Some(factory) => factory(ctx, network, addr),
        None => production_listen_callback(ctx, network, addr),
    }
}

// --- loginTimeout -------------------------------------------------------------

/// Go `loginTimeout` (10 minutes): the browser-flow wait budget. A variable
/// seam so the timeout test can shorten it.
const DEFAULT_LOGIN_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(600);

static LOGIN_TIMEOUT: OnceLock<RwLock<std::time::Duration>> = OnceLock::new();

fn login_timeout_lock() -> &'static RwLock<std::time::Duration> {
    LOGIN_TIMEOUT.get_or_init(|| RwLock::new(DEFAULT_LOGIN_TIMEOUT))
}

/// Test-only shortening of the login wait budget (no Go equivalent; the
/// Go suite has no timeout test).
#[cfg(test)]
pub fn set_login_timeout_for_tests(
    timeout: std::time::Duration,
) -> Box<dyn Fn() + Send + Sync> {
    install(login_timeout_lock(), timeout)
}

/// Go reads `loginTimeout` directly.
pub fn login_timeout() -> std::time::Duration {
    *login_timeout_lock()
        .read()
        .unwrap_or_else(|e| e.into_inner())
}

// --- func() hooks ------------------------------------------------------------

/// Go seam hook type: `func()` with no arguments and no result.
pub(crate) type Hook = Arc<dyn Fn() + Send + Sync>;

static ON_BEFORE_PERSIST_REFRESH: OnceLock<RwLock<Option<Hook>>> = OnceLock::new();
static ON_BEFORE_REMOVE_CREDENTIALS: OnceLock<RwLock<Option<Hook>>> = OnceLock::new();
static ON_FILE_LOCK_CONTENDED: OnceLock<RwLock<Option<Hook>>> = OnceLock::new();

fn hook_lock<T>(init: &'static OnceLock<RwLock<Option<T>>>) -> &'static RwLock<Option<T>> {
    init.get_or_init(|| RwLock::new(None))
}

/// Go `onBeforePersistRefresh = func() { ... }` + cleanup to nil (token.go).
/// Not yet consumed: the `chatgpt_test.go` refresh tests (next slice) use it.
#[cfg(test)]
#[allow(dead_code)]
pub fn set_on_before_persist_refresh(hook: Hook) -> Box<dyn Fn() + Send + Sync> {
    install(hook_lock(&ON_BEFORE_PERSIST_REFRESH), Some(hook))
}

/// Go `onBeforeRemoveCredentials = func() { ... }` + cleanup to nil
/// (chatgpt.go).
#[cfg(test)]
pub fn set_on_before_remove_credentials(hook: Hook) -> Box<dyn Fn() + Send + Sync> {
    install(hook_lock(&ON_BEFORE_REMOVE_CREDENTIALS), Some(hook))
}

/// Go `onFileLockContended = func() { ... }` + cleanup to nil (lock.go).
#[cfg(test)]
pub fn set_on_file_lock_contended(hook: Hook) -> Box<dyn Fn() + Send + Sync> {
    install(hook_lock(&ON_FILE_LOCK_CONTENDED), Some(hook))
}

/// Invokes the hook when set (nil in production).
fn fire(lock: &'static RwLock<Option<Hook>>) {
    let hook = lock.read().unwrap_or_else(|e| e.into_inner()).clone();
    if let Some(hook) = hook {
        hook();
    }
}

/// Go `onBeforePersistRefresh != nil` (token.go).
pub fn on_before_persist_refresh() {
    fire(hook_lock(&ON_BEFORE_PERSIST_REFRESH))
}

/// Go `onBeforeRemoveCredentials != nil` (chatgpt.go).
pub fn on_before_remove_credentials() {
    fire(hook_lock(&ON_BEFORE_REMOVE_CREDENTIALS))
}

/// Go `onFileLockContended != nil` (lock.go).
pub fn on_file_lock_contended() {
    fire(hook_lock(&ON_FILE_LOCK_CONTENDED))
}
