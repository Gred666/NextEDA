//! Standalone plugin package, market, importer, and conformance-test binary (`nexteda-pkg`) (#595).
//!
//! Isolates heavy package-management dependencies (`reqwest`, `jiff`, archive extraction, vendor-name
//! catalog, Agent Plugins importer, conformance harness, and the Plugin Manager MCP server) outside
//! the slim `nexteda-host` runtime kernel.

pub mod bundle_zip;
pub mod endorsement;
pub mod market;
pub mod net_fetch;
pub mod plugin_import;
pub mod plugin_install;
pub mod plugin_manager;
pub mod plugin_test;
pub(crate) mod public_web;
pub mod seed_cache;
pub mod site_login;
mod system_proxy;
pub mod trust;
pub(crate) mod vendors;
pub mod web_call;

pub const VERSION: &str = env!("CARGO_PKG_VERSION");
