//! Port of `pkg/environment/sandbox.go`.

const SANDBOX_VM_ID_ENV: &str = "SANDBOX_VM_ID";

/// Reports whether we run inside a Docker sandbox VM.
pub fn in_sandbox() -> bool {
    std::env::var_os(SANDBOX_VM_ID_ENV).is_some_and(|v| !v.is_empty())
}

#[cfg(test)]
mod tests {
    use super::super::testutil;
    use super::*;

    #[test]
    fn in_sandbox_cases() {
        let _g = testutil::global_lock_blocking();
        let prev = std::env::var_os(SANDBOX_VM_ID_ENV);
        testutil::set_env(SANDBOX_VM_ID_ENV, "");
        assert!(!in_sandbox());
        testutil::set_env(SANDBOX_VM_ID_ENV, "some-uuid");
        assert!(in_sandbox());
        match prev {
            Some(v) => std::env::set_var(SANDBOX_VM_ID_ENV, v),
            None => testutil::unset_env(SANDBOX_VM_ID_ENV),
        }
    }
}
