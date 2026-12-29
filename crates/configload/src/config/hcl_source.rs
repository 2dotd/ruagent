//! Go `hcl.NewSource` (`pkg/config/hcl/source.go`): decorates a [`Source`]
//! so HCL documents are converted to YAML on read. The converter lives in
//! `ruagent_config::hcl`; the decorator lives here because `Source` does.

use std::sync::Arc;

use async_trait::async_trait;
use ruagent_core::Context;

use super::source::{DynSource, EncryptedConfigSource, Source};
use crate::error::{Error, Result};

/// Go `hcl.source`.
struct HclSource(DynSource);

/// Go `hcl.NewSource`: `.hcl` names (or HCL-looking content, for OCI
/// artifacts and URLs) are converted; anything else passes through.
pub fn new_hcl_source(inner: DynSource) -> DynSource {
    Arc::new(HclSource(inner))
}

#[async_trait]
impl Source for HclSource {
    fn name(&self) -> String {
        self.0.name()
    }

    fn parent_dir(&self) -> String {
        self.0.parent_dir()
    }

    async fn read(&self, ctx: &Context) -> Result<Vec<u8>> {
        let data = self.0.read(ctx).await?;
        ruagent_config::hcl::read_source(&self.0.name(), data)
            .map_err(|e| Error::msg(e.to_string()))
    }

    /// Go `source.EncryptedConfig`: keeps the decorator transparent to
    /// callers that type-assert for the capability.
    fn as_encrypted_config_source(&self) -> Option<&dyn EncryptedConfigSource> {
        self.0.as_encrypted_config_source()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::source::new_bytes_source;

    #[tokio::test]
    async fn converts_hcl_and_passes_yaml_through() {
        let ctx = Context::background();
        let yaml = b"agents:\n  root: {}\n".to_vec();
        let src = new_hcl_source(new_bytes_source("a.yaml", yaml.clone()));
        assert_eq!(src.read(&ctx).await.unwrap(), yaml);
        assert_eq!(src.name(), "a.yaml");

        let src = new_hcl_source(new_bytes_source(
            "a.hcl",
            "agent \"root\" {\n  model = \"auto\"\n}\n",
        ));
        let out = String::from_utf8(src.read(&ctx).await.unwrap()).unwrap();
        assert!(
            out.contains("agents:") && out.contains("model: auto"),
            "{out}"
        );
        assert!(src.as_encrypted_config_source().is_none());

        let err = new_hcl_source(new_bytes_source("bad.hcl", "agent {"))
            .read(&ctx)
            .await
            .unwrap_err();
        assert!(
            err.to_string().starts_with("parsing HCL config file: "),
            "{err}"
        );
    }
}
