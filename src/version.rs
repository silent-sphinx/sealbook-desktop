//! The version this build reports.

/// Release builds set `SEALBOOK_VERSION` when compiling; other builds report the
/// version in `Cargo.toml`.
pub const VERSION: &str = match option_env!("SEALBOOK_VERSION") {
    Some(version) if !version.is_empty() => version,
    _ => env!("CARGO_PKG_VERSION"),
};
