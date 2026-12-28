//! Port of `pkg/tools/mcp/tokenstore.go`: the `OAuthTokenStore` interface,
//! the process-wide default-store factory seam used by
//! `NewKeyringTokenStore` and remote MCP toolsets, the context plumbing read
//! by `Creator`/`NewRemoteToolsetFromConfig`, and the in-memory store.
//!
//! Deviations from Go (docs/port/mcp.md):
//! - `concurrent.Map[string, *OAuthToken]` → `RwLock<BTreeMap<String,
//!   OAuthToken>>` (same semantics; house style).
//! - Go's `oauthTokenLister` type assertion → an optional capability method
//!   on the store trait defaulting to `None` (Rust trait objects cannot be
//!   upcast to unrelated traits; `list_oauth_tokens` behaviour is
//!   identical).
//! - Go's interface type assertions (`store.(*InMemoryTokenStore)`) need an
//!   `as_any` escape hatch on the trait, mirroring `McpClient::as_any`.
//! - `keyringstore` (OS keyring + multi-platform file locks) is deferred out
//!   of wave-1b; `new_keyring_token_store` keeps Go's name and semantics:
//!   without a registered keyring-backed factory it is the default store.
//! - Go resolves a nil token store eagerly at toolset construction; Rust
//!   resolves it lazily on first `RemoteMcpClient::token_store()` access
//!   (same instance identity, see remote.rs).

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, OnceLock, RwLock};

use ruagent_core::Context;

use crate::oauthflow::OAuthToken;

/// Go `OAuthTokenStore`.
pub trait OAuthTokenStore: Send + Sync {
    /// Go `GetToken`; missing key → "no token found for resource: %s".
    fn get_token(&self, resource_url: &str) -> anyhow::Result<OAuthToken>;
    /// Go `StoreToken`.
    fn store_token(&self, resource_url: &str, token: &OAuthToken) -> anyhow::Result<()>;
    /// Go `RemoveToken`.
    fn remove_token(&self, resource_url: &str) -> anyhow::Result<()>;
    /// Go's `oauthTokenLister` type assertion as an optional capability:
    /// stores that can enumerate every token (the persistent keyring-backed
    /// one, once registered) override this; the default `None` marks a store
    /// that is not a lister (including `InMemoryTokenStore`).
    fn list_oauth_tokens(&self) -> Option<Vec<OAuthTokenEntry>> {
        None
    }
    /// Go type switches/assertions on concrete store types (deviation:
    /// mirrors `McpClient::as_any`).
    fn as_any(&self) -> &dyn std::any::Any;
}

/// Go `OAuthTokenStoreFactory` (`func() OAuthTokenStore`).
pub type OAuthTokenStoreFactory = Arc<dyn Fn() -> Arc<dyn OAuthTokenStore> + Send + Sync>;

struct Defaults {
    factory: OAuthTokenStoreFactory,
    store: Option<Arc<dyn OAuthTokenStore>>,
}

/// Go `defaultStoreMu`/`defaultFactory`/`defaultStore` package vars.
fn defaults() -> &'static Mutex<Defaults> {
    static DEFAULTS: OnceLock<Mutex<Defaults>> = OnceLock::new();
    DEFAULTS.get_or_init(|| {
        Mutex::new(Defaults {
            // Go: `defaultFactory OAuthTokenStoreFactory = NewInMemoryTokenStore`.
            factory: in_memory_factory(),
            store: None,
        })
    })
}

/// Poison-tolerant lock: a test may panic while the guard is held (the
/// SetDefaultTokenStoreFactory panic test), and Go's mutex survives the
/// equivalent unwind.
fn lock_defaults() -> std::sync::MutexGuard<'static, Defaults> {
    defaults()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn in_memory_factory() -> OAuthTokenStoreFactory {
    Arc::new(|| new_in_memory_token_store())
}

/// Go `SetDefaultTokenStoreFactory`. `None` is Go's nil factory → the
/// in-memory default. Panics when called after the default store was
/// already created, surfacing the misordering instead of silently handing
/// out divergent stores.
pub fn set_default_token_store_factory(factory: Option<OAuthTokenStoreFactory>) {
    let factory = factory.unwrap_or_else(in_memory_factory);
    let mut d = lock_defaults();
    if d.store.is_some() {
        panic!("mcp: SetDefaultTokenStoreFactory called after the default token store was already created");
    }
    d.factory = factory;
}

/// Go `defaultTokenStore`: lazily builds the process-wide store and returns
/// the same instance to every caller. The factory runs under the mutex so a
/// concurrent factory install can never hand out a second, divergent store.
pub fn default_token_store() -> Arc<dyn OAuthTokenStore> {
    let mut d = lock_defaults();
    if d.store.is_none() {
        let factory = d.factory.clone();
        d.store = Some(factory());
    }
    d.store.clone().expect("default store built above")
}

/// Go `NewKeyringTokenStore`: the process-wide persistent OAuth token
/// store. The name is kept for compatibility; without an optional
/// keyring-backed store registered via the factory (pkg/tools/mcp/
/// keyringstore, deferred out of wave-1b), it is the default store.
pub fn new_keyring_token_store() -> Arc<dyn OAuthTokenStore> {
    default_token_store()
}

/// Go `tokenStoreContextKey{}` + `WithOAuthTokenStore`. The context value
/// type is `Option<Arc<…>>` so a nil store shadows an earlier one with
/// "use the process-wide default" (Go stores the nil interface the same
/// way; `ruagent_core::Context` shadows values copy-on-write).
///
/// Go `WithOAuthTokenStore`: returns a context whose remote MCP toolsets
/// (built via `create_tool_set` / `remote_tool_set_from_config`) keep their
/// OAuth tokens in `store` instead of the process-wide one. Embedders
/// hosting several isolated sessions in one process use it so sessions
/// never see each other's tokens. A nil store restores the default.
pub fn with_oauth_token_store(ctx: &Context, store: Option<Arc<dyn OAuthTokenStore>>) -> Context {
    ctx.with_value(store)
}

/// Go `oauthTokenStoreFromContext`: the store installed by
/// [`with_oauth_token_store`], or `None` when the process-wide default
/// applies.
pub fn oauth_token_store_from_context(ctx: &Context) -> Option<Arc<dyn OAuthTokenStore>> {
    ctx.value::<Option<Arc<dyn OAuthTokenStore>>>()
        .cloned()
        .flatten()
}

/// Go `OAuthTokenEntry`: pairs a stored OAuth token with its resource URL.
#[derive(Clone, Debug)]
pub struct OAuthTokenEntry {
    pub resource_url: String,
    pub token: OAuthToken,
}

/// Go `ListOAuthTokens`: every OAuth token from the registered persistent
/// store. Stores that cannot enumerate (the in-memory default) yield Go's
/// error.
pub fn list_oauth_tokens() -> anyhow::Result<Vec<OAuthTokenEntry>> {
    let store = new_keyring_token_store();
    store
        .list_oauth_tokens()
        .ok_or_else(|| anyhow::anyhow!("persistent OAuth token store not available"))
}

/// Go `RemoveOAuthToken`: deletes the token stored for `resource_url`.
pub fn remove_oauth_token(resource_url: &str) -> anyhow::Result<()> {
    new_keyring_token_store().remove_token(resource_url)
}

/// Go `InMemoryTokenStore` (backed by `concurrent.Map` in Go).
#[derive(Default)]
pub struct InMemoryTokenStore {
    tokens: RwLock<BTreeMap<String, OAuthToken>>,
}

/// Go `NewInMemoryTokenStore`.
pub fn new_in_memory_token_store() -> Arc<dyn OAuthTokenStore> {
    Arc::new(InMemoryTokenStore::default())
}

impl OAuthTokenStore for InMemoryTokenStore {
    fn get_token(&self, resource_url: &str) -> anyhow::Result<OAuthToken> {
        self.tokens
            .read()
            .unwrap()
            .get(resource_url)
            .cloned()
            .ok_or_else(|| anyhow::anyhow!("no token found for resource: {resource_url}"))
    }

    fn store_token(&self, resource_url: &str, token: &OAuthToken) -> anyhow::Result<()> {
        self.tokens
            .write()
            .unwrap()
            .insert(resource_url.to_string(), token.clone());
        Ok(())
    }

    fn remove_token(&self, resource_url: &str) -> anyhow::Result<()> {
        self.tokens.write().unwrap().remove(resource_url);
        Ok(())
    }

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}

/// Go `resetDefaultStore` (tokenstore_factory_test.go): restores the
/// process-wide factory state so each test starts from a clean slate. The
/// returned guard restores the previous state on drop (Go `t.Cleanup`),
/// discarding any store the test created — Go's cleanup does the same.
#[cfg(test)]
pub(crate) fn reset_default_store() -> DefaultStoreReset {
    let mut d = lock_defaults();
    let saved = DefaultStoreReset {
        prev_factory: d.factory.clone(),
        prev_store: d.store.take(),
    };
    d.factory = in_memory_factory();
    saved
}

/// Guard returned by [`reset_default_store`].
#[cfg(test)]
pub(crate) struct DefaultStoreReset {
    prev_factory: OAuthTokenStoreFactory,
    prev_store: Option<Arc<dyn OAuthTokenStore>>,
}

#[cfg(test)]
impl Drop for DefaultStoreReset {
    fn drop(&mut self) {
        let mut d = lock_defaults();
        d.factory = self.prev_factory.clone();
        d.store = self.prev_store.take();
    }
}

/// Go `defaultStoreInitialized` (tokenstore_context_test.go:35).
#[cfg(test)]
pub(crate) fn default_store_initialized() -> bool {
    lock_defaults().store.is_some()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::creator::remote_tool_set_from_config;
    use crate::remote::RemoteMcpClient;
    use crate::toolset::Toolset;
    use ruagent_config::latest;
    use ruagent_platform::environment::MapEnvProvider;
    use std::collections::BTreeMap;

    /// Go's package-level tests touch the default store serially; Rust runs
    /// tests in parallel, so every test that touches the process-wide state
    /// holds the crate-wide lock for its duration. Lazy default resolution
    /// (see `RemoteMcpClient::token_store`) keeps every other test in the
    /// crate off the global store entirely. Tokio mutex (not std): the
    /// context tests hold it across `.await` points (`await_holding_lock`).
    async fn test_lock() -> tokio::sync::MutexGuard<'static, ()> {
        crate::test_lock::lock().await
    }

    fn token(access: &str) -> OAuthToken {
        OAuthToken {
            access_token: access.into(),
            ..Default::default()
        }
    }

    // ---- tokenstore_factory_test.go ----

    /// Go `TestDefaultTokenStore_ReturnsSameInstance`.
    #[tokio::test]
    async fn default_token_store_returns_same_instance() {
        let _guard = test_lock().await;
        let _reset = reset_default_store();
        let a = default_token_store();
        let b = default_token_store();
        assert!(
            Arc::ptr_eq(&a, &b),
            "default_token_store must return the same instance on every call"
        );
    }

    /// Go `TestSetDefaultTokenStoreFactory_UsesFactory`.
    #[tokio::test]
    async fn set_default_token_store_factory_uses_factory() {
        let _guard = test_lock().await;
        let _reset = reset_default_store();
        let want: Arc<dyn OAuthTokenStore> = new_in_memory_token_store();
        let want_handle = want.clone();
        set_default_token_store_factory(Some(Arc::new(move || want_handle.clone())));
        let got = default_token_store();
        assert!(
            Arc::ptr_eq(&got, &want),
            "default_token_store must use the registered factory"
        );
    }

    /// Go `TestSetDefaultTokenStoreFactory_NilFallsBackToInMemory`.
    #[tokio::test]
    async fn set_default_token_store_factory_nil_falls_back_to_in_memory() {
        let _guard = test_lock().await;
        let _reset = reset_default_store();
        set_default_token_store_factory(None);
        let store = default_token_store();
        assert!(
            store
                .as_any()
                .downcast_ref::<InMemoryTokenStore>()
                .is_some(),
            "nil factory must fall back to the in-memory store"
        );
    }

    /// Go `TestSetDefaultTokenStoreFactory_PanicsAfterStoreCreated`
    /// (Go `recover()` ↔ `catch_unwind`; the panic message on stderr is
    /// expected noise, same as in Go).
    #[tokio::test]
    async fn set_default_token_store_factory_panics_after_store_created() {
        let _guard = test_lock().await;
        let _reset = reset_default_store();
        let _forced = default_token_store(); // force creation

        let result = std::panic::catch_unwind(|| {
            set_default_token_store_factory(Some(Arc::new(|| new_in_memory_token_store())));
        });
        assert!(
            result.is_err(),
            "expected panic when setting factory after store creation"
        );
    }

    // ---- tokenstore_context_test.go ----
    // These tests touch the process-wide default store (via
    // reset_default_store) and therefore hold TEST_LOCK; Rust runs tests in
    // parallel, unlike Go's serial ones.

    const CTX_STORE_TEST_URL: &str = "https://mcp.example.com/mcp";

    /// Go `newRemoteToolsetFromContext`. Go goes through `Creator`, which
    /// dispatches a remote-URL toolset straight to
    /// `NewRemoteToolsetFromConfig` (mcp.go:166) — the same function called
    /// here (the dispatch hop itself is covered by
    /// `creator::tests::remote_toolset_expands_url_and_sets_kind`).
    async fn new_remote_toolset_from_context(ctx: &Context) -> Arc<Toolset> {
        let toolset = latest::Toolset {
            r#type: "mcp".into(),
            name: "remote".into(),
            remote: latest::Remote {
                url: CTX_STORE_TEST_URL.into(),
                transport_type: "streamable".into(),
                ..Default::default()
            },
            ..Default::default()
        };
        let env: Arc<dyn ruagent_platform::environment::Provider> =
            Arc::new(MapEnvProvider::new(Vec::<(&str, &str)>::new()));
        remote_tool_set_from_config(ctx, &toolset, env).await
    }

    /// Go `ts.(*Toolset).mcpClient.(*remoteMCPClient)` assertion.
    fn remote_client(ts: &Arc<Toolset>) -> &RemoteMcpClient {
        ts.client()
            .as_any()
            .downcast_ref::<RemoteMcpClient>()
            .expect("remote toolset should use RemoteMcpClient")
    }

    /// Go `TestWithOAuthTokenStore_IsolatesSessionsForSameResource`.
    #[tokio::test]
    async fn with_oauth_token_store_isolates_sessions_for_same_resource() {
        let _guard = test_lock().await;
        let _reset = reset_default_store();

        let store_a: Arc<dyn OAuthTokenStore> = new_in_memory_token_store();
        let store_b: Arc<dyn OAuthTokenStore> = new_in_memory_token_store();
        let ctx_a = with_oauth_token_store(&Context::background(), Some(store_a.clone()));
        let ctx_b = with_oauth_token_store(&Context::background(), Some(store_b.clone()));
        let ts_a = new_remote_toolset_from_context(&ctx_a).await;
        let ts_b = new_remote_toolset_from_context(&ctx_b).await;
        let client_a = remote_client(&ts_a);
        let client_b = remote_client(&ts_b);

        assert!(Arc::ptr_eq(&client_a.token_store(), &store_a));
        assert!(Arc::ptr_eq(&client_b.token_store(), &store_b));

        // 🔁 Go also asserts the oauthTransport is bound to the injected
        // store (transportA.tokenStore via createHTTPClient); the transport
        // core landed in wave-1b-3, the client wiring lands in wave-1b-4.

        store_a
            .store_token(CTX_STORE_TEST_URL, &token("a"))
            .unwrap();
        assert!(
            client_b
                .token_store()
                .get_token(CTX_STORE_TEST_URL)
                .is_err(),
            "session B must not see session A's token"
        );
        let tok = store_a.get_token(CTX_STORE_TEST_URL).unwrap();
        assert_eq!(tok.access_token, "a");

        assert!(
            !default_store_initialized(),
            "an override must not build the process-wide store"
        );
    }

    /// Go `TestWithOAuthTokenStore_SharedOverrideIsSharedWithinTeam`.
    #[tokio::test]
    async fn with_oauth_token_store_shared_override_is_shared_within_team() {
        let _guard = test_lock().await;
        let _reset = reset_default_store();

        let store: Arc<dyn OAuthTokenStore> = new_in_memory_token_store();
        let ctx = with_oauth_token_store(&Context::background(), Some(store.clone()));
        let first_ts = new_remote_toolset_from_context(&ctx).await;
        let second_ts = new_remote_toolset_from_context(&ctx).await;
        let first = remote_client(&first_ts);
        let second = remote_client(&second_ts);

        assert!(Arc::ptr_eq(&first.token_store(), &store));
        assert!(Arc::ptr_eq(&second.token_store(), &store));
        first
            .token_store()
            .store_token(CTX_STORE_TEST_URL, &token("shared"))
            .unwrap();
        let tok = second.token_store().get_token(CTX_STORE_TEST_URL).unwrap();
        assert_eq!(tok.access_token, "shared");

        assert!(!default_store_initialized());
    }

    /// Go `TestWithOAuthTokenStore_DefaultUnchanged`.
    #[tokio::test]
    async fn with_oauth_token_store_default_unchanged() {
        let _guard = test_lock().await;
        let _reset = reset_default_store();

        let ts = new_remote_toolset_from_context(&Context::background()).await;
        let client = remote_client(&ts);
        // Deviation: Go resolves the default store eagerly at construction;
        // Rust resolves lazily on first access, so touch it before the
        // initialization flag check (docs/port/mcp.md).
        let store = client.token_store();
        assert!(
            default_store_initialized(),
            "no override must keep building the process-wide store"
        );
        assert!(Arc::ptr_eq(&store, &new_keyring_token_store()));

        // A nil override explicitly resets to the default, and the exported
        // constructors without a ctx keep using it as well.
        let ctx = with_oauth_token_store(&Context::background(), None);
        let via_nil_ts = new_remote_toolset_from_context(&ctx).await;
        let via_nil = remote_client(&via_nil_ts);
        assert!(Arc::ptr_eq(
            &via_nil.token_store(),
            &new_keyring_token_store()
        ));
        let exported = Toolset::new_remote(
            "remote",
            CTX_STORE_TEST_URL,
            "streamable",
            BTreeMap::new(),
            false,
            None,
            None,
            None,
        );
        let exported_client = exported
            .client()
            .as_any()
            .downcast_ref::<RemoteMcpClient>()
            .unwrap();
        assert!(Arc::ptr_eq(
            &exported_client.token_store(),
            &new_keyring_token_store()
        ));
    }
}
