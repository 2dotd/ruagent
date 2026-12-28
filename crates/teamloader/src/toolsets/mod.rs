//! Port of `pkg/teamloader/toolsets`.

pub mod catalog;
pub mod creators;

pub use catalog::{BuiltinToolsetInfo, BUILTIN_TOOLSETS};
pub use creators::{
    default_toolset_creators, filesystem_creator, mcp_catalog_creator, new_default_toolset_registry,
    shell_creator,
};
