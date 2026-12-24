//! Version registry plumbing shared by `latest`, the frozen `v0..v15`
//! modules and `legacy` (Go `config.VersionRegistrar` + the `Register`
//! functions). Parsers decode one version; upgraders run in order and each
//! upgrades the previous version's value, passing others through.

use std::collections::BTreeMap;

use crate::error::Result;
use crate::latest;

/// A decoded config of some version (Go `any` holding `vN.Config`).
#[derive(Debug, Clone)]
pub enum Parsed {
    Latest(Box<latest::Config>),
    /// A frozen version's document after its strict parse (see `legacy`).
    Legacy {
        version: u32,
        doc: serde_yaml::Value,
    },
}

pub type ParseFn = fn(&[u8]) -> Result<Parsed>;
pub type UpgradeFn = fn(Parsed, &[u8]) -> Result<Parsed>;
pub type Parsers = BTreeMap<String, ParseFn>;
pub type Upgraders = Vec<UpgradeFn>;

/// Go `VersionRegistrar`: adds parsers and ordered migrations.
pub type VersionRegistrar = fn(&mut Parsers, &mut Upgraders);

/// Go `versions`: the optional registrar first, then latest (always present).
pub fn versions(register: Option<VersionRegistrar>) -> (Parsers, Upgraders) {
    let mut parsers = Parsers::new();
    let mut upgraders = Upgraders::new();
    if let Some(r) = register {
        r(&mut parsers, &mut upgraders);
    }
    latest::register(&mut parsers, &mut upgraders);
    (parsers, upgraders)
}
