//! Platform services below `ruagent-model` (layout v2, see PORTING.md).
//! `httpclient`, `modelsdev`, `modelinfo`, `catalog`, `chatgpt` are owned by
//! ru-model; `environment` by ru-config; `userconfig` by ru-cli; the rest by
//! ru-platform-b. Commented modules are enabled once their owner creates the dir.
//!
//! `catalog` ports `pkg/model/provider/catalog`: Go's `modelinfo` imports it,
//! so it must sit at or below this crate to keep the DAG acyclic.

// pub mod attachment;
// pub mod cache;
pub mod catalog;
// pub mod desktop;
pub mod environment;
// pub mod evaluator;
// pub mod harness;
pub mod httpclient;
// pub mod hubauth;
// pub mod js;
pub mod modelinfo;
pub mod modelsdev;
// pub mod promptattach;
// pub mod telemetry;
// pub mod upstream;
// pub mod userconfig;
// pub mod useragent;
