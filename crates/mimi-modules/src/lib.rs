//! MiMi addons ("modules"): programs that give MiMi tools to see and act on other things.
//!
//! A module is a folder with a `module.toml` that names a command. MiMi starts the
//! command and speaks the Model Context Protocol with it over its standard streams, so
//! a module can be written in any language, and an MCP server is a module as it is.

pub mod client;
pub mod error;
pub mod manifest;
pub mod protocol;

pub use client::{Connection, Session};
pub use error::{ModuleError, ModuleResult};
pub use manifest::{search_roots, search_roots_with, Catalog, Era, Module, MANIFEST};
pub use protocol::{Tool, ToolOutcome};
