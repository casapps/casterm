//! CASTERM library used by the native and server entrypoints.

pub mod app;
mod assets;
pub mod cli;
pub mod config;
mod platform;
mod server;
mod state;
mod support;
mod ui;

/// Build metadata.
pub mod build_info {
    /// Const-compatible `Option::unwrap_or` for `&'static str`.
    const fn str_or(opt: Option<&'static str>, default: &'static str) -> &'static str {
        match opt {
            Some(value) if !value.is_empty() => value,
            _ => default,
        }
    }

    pub const VERSION: &str = str_or(option_env!("APP_VERSION"), env!("CARGO_PKG_VERSION"));
    pub const OFFICIAL_SITE: &str = str_or(option_env!("APP_OFFICIAL_SITE"), "");
    pub const COMMIT_ID: &str = str_or(option_env!("APP_COMMIT_ID"), "unknown");
    pub const BUILD_EPOCH: &str = str_or(option_env!("APP_BUILD_EPOCH"), "0");
}
