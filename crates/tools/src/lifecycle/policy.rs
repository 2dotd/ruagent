//! Port of `pkg/tools/lifecycle/policy.go` plus the `Policy`/`Backoff`/
//! `CrashLoop`/`Restart` types from `supervisor.go`.

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use ruagent_core::Context;

use super::{Error, Result};

pub type BoxFuture<T> = Pin<Box<dyn Future<Output = T> + Send>>;
/// Called with `Wait()`'s result when the session ends.
pub type OnDisconnectFn = Arc<dyn Fn(Option<Error>) -> BoxFuture<()> + Send + Sync>;
/// Called after each successful reconnect.
pub type OnRestartFn = Arc<dyn Fn(Context) -> BoxFuture<()> + Send + Sync>;
/// Called once when the supervisor enters `Failed`.
pub type OnFailedFn = Arc<dyn Fn(Option<Error>) -> BoxFuture<()> + Send + Sync>;
/// Wraps session close + watcher teardown during Stop (Go `Policy.Shutdown`).
pub type ShutdownFn =
    Arc<dyn Fn(Context, BoxFuture<Result<()>>) -> BoxFuture<Result<()>> + Send + Sync>;

/// How the supervisor reacts to an unexpected disconnect.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Restart {
    /// Reconnect after a non-nil Wait result or a forced reconnect.
    #[default]
    OnFailure,
    /// Transition to Failed when the session ends.
    Never,
    /// Reconnect even after a clean Wait result.
    Always,
}

/// YAML restart string → enum (unknown values fall back to on_failure).
pub fn parse_restart(s: &str) -> Restart {
    match s {
        "never" => Restart::Never,
        "always" => Restart::Always,
        _ => Restart::OnFailure,
    }
}

/// Crash-loop detector: `threshold` ServerCrashed disconnects within
/// `window` stop restarting. Zero values default to 3 / 1 minute.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct CrashLoop {
    pub threshold: usize,
    pub window: Duration,
}

impl CrashLoop {
    pub(crate) fn threshold(&self) -> usize {
        if self.threshold == 0 {
            3
        } else {
            self.threshold
        }
    }
    pub(crate) fn window(&self) -> Duration {
        if self.window.is_zero() {
            Duration::from_secs(60)
        } else {
            self.window
        }
    }
}

/// Restart backoff. Zero values default to 1s..32s, ×2, no jitter.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Backoff {
    pub initial: Duration,
    pub max: Duration,
    pub multiplier: f64,
    /// 0..1 fraction; 0 disables.
    pub jitter: f64,
}

impl Backoff {
    /// Wait before attempt `attempt` (0-based). `rand_float` is in [0, 1).
    pub fn delay(&self, attempt: u32, rand_float: impl Fn() -> f64) -> Duration {
        let initial = if self.initial.is_zero() {
            Duration::from_secs(1)
        } else {
            self.initial
        };
        let mul = if self.multiplier <= 0.0 {
            2.0
        } else {
            self.multiplier
        };
        let max = if self.max.is_zero() {
            Duration::from_secs(32)
        } else {
            self.max
        };
        let raw = initial.as_secs_f64() * mul.powi(attempt.min(i32::MAX as u32) as i32);
        let mut d = if raw.is_finite() {
            Duration::from_secs_f64(raw.min(max.as_secs_f64()))
        } else {
            max
        };
        d = d.min(max);
        if self.jitter > 0.0 {
            let j = self.jitter.min(1.0);
            let offset = (rand_float() * 2.0 - 1.0) * j * d.as_secs_f64();
            d = Duration::from_secs_f64((d.as_secs_f64() + offset).max(0.0));
        }
        d
    }
}

/// How a Supervisor manages a connection over time. `Default` gives the
/// historical behaviour: on_failure, 5 attempts, 1s..32s backoff.
#[derive(Clone, Default)]
pub struct Policy {
    pub restart: Restart,
    /// 0 = default (5); negative = unlimited.
    pub max_attempts: i32,
    pub backoff: Backoff,
    /// Bounds teardown waiting and the initial connect in Start. Zero = none.
    pub startup_timeout: Duration,
    /// Carried through to the toolset; the supervisor does not use it.
    pub call_timeout: Duration,
    pub crash_loop: CrashLoop,
    pub on_disconnect: Option<OnDisconnectFn>,
    pub on_restart: Option<OnRestartFn>,
    pub on_failed: Option<OnFailedFn>,
    pub shutdown: Option<ShutdownFn>,
    /// Go `Logger`: the tracing label for lifecycle logs.
    pub logger: Option<String>,
}

impl std::fmt::Debug for Policy {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Policy")
            .field("restart", &self.restart)
            .field("max_attempts", &self.max_attempts)
            .field("backoff", &self.backoff)
            .field("startup_timeout", &self.startup_timeout)
            .field("call_timeout", &self.call_timeout)
            .field("crash_loop", &self.crash_loop)
            .field("logger", &self.logger)
            .finish_non_exhaustive()
    }
}

impl Policy {
    /// 0 → 5; negative → unlimited (-1); positive as configured.
    pub fn effective_max_attempts(&self) -> i32 {
        if self.max_attempts == 0 {
            5
        } else {
            self.max_attempts
        }
    }

    pub fn with_on_disconnect<F, Fut>(mut self, f: F) -> Self
    where
        F: Fn(Option<Error>) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = ()> + Send + 'static,
    {
        self.on_disconnect = Some(Arc::new(move |e| Box::pin(f(e))));
        self
    }

    pub fn with_on_restart<F, Fut>(mut self, f: F) -> Self
    where
        F: Fn(Context) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = ()> + Send + 'static,
    {
        self.on_restart = Some(Arc::new(move |c| Box::pin(f(c))));
        self
    }

    pub fn with_on_failed<F, Fut>(mut self, f: F) -> Self
    where
        F: Fn(Option<Error>) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = ()> + Send + 'static,
    {
        self.on_failed = Some(Arc::new(move |e| Box::pin(f(e))));
        self
    }

    pub fn with_shutdown<F, Fut>(mut self, f: F) -> Self
    where
        F: Fn(Context, BoxFuture<Result<()>>) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Result<()>> + Send + 'static,
    {
        self.shutdown = Some(Arc::new(move |c, t| Box::pin(f(c, t))));
        self
    }
}

pub use ruagent_config::latest::{
    BackoffConfig, LifecycleConfig, LIFECYCLE_PROFILE_BEST_EFFORT, LIFECYCLE_PROFILE_RESILIENT,
    LIFECYCLE_PROFILE_STRICT,
};

fn std_dur(d: ruagent_config::latest::Duration) -> Duration {
    d.0.to_std()
}

/// Converts a lifecycle config into a Policy; `None` = resilient defaults.
pub fn policy_from_config(name: &str, cfg: Option<&LifecycleConfig>) -> Policy {
    let profile = cfg
        .map(|c| c.profile.as_str())
        .filter(|p| !p.is_empty())
        .unwrap_or(LIFECYCLE_PROFILE_RESILIENT);
    let mut policy = match profile {
        LIFECYCLE_PROFILE_STRICT | LIFECYCLE_PROFILE_BEST_EFFORT => Policy {
            restart: Restart::Never,
            max_attempts: -1,
            ..Default::default()
        },
        _ => Policy {
            restart: Restart::OnFailure,
            max_attempts: 5,
            ..Default::default()
        },
    };
    policy.logger = Some(format!("supervisor toolset={name}"));
    policy.startup_timeout = LifecycleConfig::effective_startup_timeout(cfg).to_std();
    policy.call_timeout = LifecycleConfig::effective_call_timeout(cfg).to_std();

    let Some(cfg) = cfg else { return policy };
    if !cfg.restart.is_empty() {
        policy.restart = parse_restart(&cfg.restart);
    }
    if cfg.max_restarts != 0 {
        policy.max_attempts = cfg.max_restarts.clamp(i32::MIN as i64, i32::MAX as i64) as i32;
    }
    if let Some(b) = &cfg.backoff {
        if !b.initial.is_zero() {
            policy.backoff.initial = std_dur(b.initial);
        }
        if !b.max.is_zero() {
            policy.backoff.max = std_dur(b.max);
        }
        if b.multiplier > 0.0 {
            policy.backoff.multiplier = b.multiplier;
        }
        if b.jitter > 0.0 {
            policy.backoff.jitter = b.jitter;
        }
    }
    policy
}

#[cfg(test)]
mod tests {
    use super::*;
    use ruagent_config::latest::Duration as CfgDuration;
    use ruagent_config::GoDuration;

    fn cfg_ms(ms: u64) -> CfgDuration {
        CfgDuration(GoDuration::from_std(Duration::from_millis(ms)))
    }

    fn cfg(profile: &str) -> LifecycleConfig {
        LifecycleConfig {
            profile: profile.into(),
            ..Default::default()
        }
    }

    #[test]
    fn nil_uses_resilient_defaults() {
        let p = policy_from_config("test", None);
        assert_eq!(p.restart, Restart::OnFailure);
        assert_eq!(p.max_attempts, 5);
        assert!(p.logger.is_some());
    }

    #[test]
    fn strict_profile() {
        let p = policy_from_config("test", Some(&cfg(LIFECYCLE_PROFILE_STRICT)));
        assert_eq!(p.restart, Restart::Never);
        assert_eq!(p.max_attempts, -1);
    }

    #[test]
    fn best_effort_profile() {
        assert_eq!(
            policy_from_config("test", Some(&cfg(LIFECYCLE_PROFILE_BEST_EFFORT))).restart,
            Restart::Never
        );
    }

    #[test]
    fn explicit_overrides() {
        let c = LifecycleConfig {
            profile: LIFECYCLE_PROFILE_RESILIENT.into(),
            restart: "always".into(),
            max_restarts: 12,
            backoff: Some(BackoffConfig {
                initial: cfg_ms(500),
                max: CfgDuration::from_secs(10),
                multiplier: 1.5,
                jitter: 0.3,
            }),
            ..Default::default()
        };
        let p = policy_from_config("test", Some(&c));
        assert_eq!(p.restart, Restart::Always);
        assert_eq!(p.max_attempts, 12);
        assert_eq!(p.backoff.initial, Duration::from_millis(500));
        assert_eq!(p.backoff.max, Duration::from_secs(10));
        assert!((p.backoff.multiplier - 1.5).abs() < 0.001);
        assert!((p.backoff.jitter - 0.3).abs() < 0.001);
    }

    #[test]
    fn partial_overrides_keep_profile_defaults() {
        let c = LifecycleConfig {
            profile: LIFECYCLE_PROFILE_RESILIENT.into(),
            max_restarts: 7,
            ..Default::default()
        };
        let p = policy_from_config("test", Some(&c));
        assert_eq!(p.restart, Restart::OnFailure, "profile default preserved");
        assert_eq!(p.max_attempts, 7, "explicit override applied");
    }

    #[test]
    fn startup_timeout() {
        assert_eq!(
            policy_from_config("test", None).startup_timeout,
            Duration::ZERO
        );
        assert_eq!(
            policy_from_config("test", Some(&cfg(LIFECYCLE_PROFILE_RESILIENT))).startup_timeout,
            Duration::ZERO
        );
        assert_eq!(
            policy_from_config("test", Some(&cfg(LIFECYCLE_PROFILE_STRICT))).startup_timeout,
            Duration::from_secs(30)
        );
        let c = LifecycleConfig {
            startup_timeout: CfgDuration::from_secs(5),
            ..Default::default()
        };
        assert_eq!(
            policy_from_config("test", Some(&c)).startup_timeout,
            Duration::from_secs(5)
        );
    }

    #[test]
    fn call_timeout() {
        assert_eq!(
            policy_from_config("test", None).call_timeout,
            Duration::ZERO
        );
        assert_eq!(
            policy_from_config("test", Some(&cfg(LIFECYCLE_PROFILE_STRICT))).call_timeout,
            Duration::ZERO,
            "call_timeout has no profile default, even under strict"
        );
        let c = LifecycleConfig {
            call_timeout: CfgDuration::from_secs(45),
            ..Default::default()
        };
        assert_eq!(
            policy_from_config("test", Some(&c)).call_timeout,
            Duration::from_secs(45)
        );
    }

    #[test]
    fn nil_equivalent_to_zero_policy() {
        let zero = Policy::default();
        let from_nil = policy_from_config("test", None);
        assert_eq!(zero.restart, from_nil.restart);
        assert_eq!(
            zero.effective_max_attempts(),
            from_nil.effective_max_attempts()
        );
        assert_eq!(zero.backoff, from_nil.backoff);
        assert_eq!(zero.startup_timeout, from_nil.startup_timeout);
        assert_eq!(zero.call_timeout, from_nil.call_timeout);
        assert!(zero.logger.is_none());
        assert!(
            from_nil.logger.is_some(),
            "policy_from_config always attaches a logger"
        );
    }

    #[test]
    fn parse_restart_values() {
        for (input, want) in [
            ("", Restart::OnFailure),
            ("on_failure", Restart::OnFailure),
            ("never", Restart::Never),
            ("always", Restart::Always),
        ] {
            assert_eq!(parse_restart(input), want, "input={input:?}");
        }
    }

    #[test]
    fn backoff_defaults() {
        let b = Backoff::default();
        let zero = || 0.0;
        assert_eq!(b.delay(0, zero), Duration::from_secs(1));
        assert_eq!(b.delay(1, zero), Duration::from_secs(2));
        assert_eq!(b.delay(2, zero), Duration::from_secs(4));
        assert_eq!(
            b.delay(6, zero),
            Duration::from_secs(32),
            "64s capped to default max"
        );
    }

    #[test]
    fn backoff_jitter() {
        let b = Backoff {
            initial: Duration::from_millis(100),
            jitter: 0.5,
            ..Default::default()
        };
        assert_eq!(b.delay(0, || 1.0), Duration::from_millis(150));
        assert_eq!(b.delay(0, || 0.0), Duration::from_millis(50));
    }

    #[test]
    fn backoff_huge_attempt_does_not_overflow() {
        assert_eq!(
            Backoff::default().delay(u32::MAX, || 0.0),
            Duration::from_secs(32)
        );
    }
}
