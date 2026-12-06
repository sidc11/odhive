//! OdHive core: all domain logic lives here. Server, CLI and UI only consume it.
#![forbid(unsafe_code)]

// OdHive supports Linux only.
#[cfg(not(target_os = "linux"))]
compile_error!("OdHive supports Linux only");

pub mod autofix;
pub mod autostart;
pub mod browser;
pub mod bundle;
pub mod conf;
pub mod config;
pub mod container;
pub mod db;
pub mod editor;
pub mod envcheck;
pub mod events;
pub mod feature;
pub mod fsutil;
pub mod git;
pub mod launch;
pub mod logs;
pub mod mail;
pub mod manager;
pub mod mcp;
pub mod modules;
pub mod names;
pub mod paths;
pub mod pglog;
pub mod pgsource;
pub mod pidfile;
pub mod platform;
pub mod ports;
pub mod preset;
pub(crate) mod proc;
pub mod project;
pub mod python;
pub mod reload;
pub mod requirements;
pub mod schema;
pub mod service_lock;
pub mod setup;
pub mod sources;
pub mod supervisor;
pub mod syslib;
#[cfg(test)]
pub(crate) mod testpg;
pub mod testrun;
pub mod token;
pub mod usage;
pub mod venv;
pub mod version;
pub mod workspace;
