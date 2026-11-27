//! Command-line entry point.
//!
//! T01 fixes the module surface; T04 implements argument parsing and dispatch.

use std::ffi::OsString;

/// Parse `args` and run the requested subcommand, returning the process exit code.
pub fn run_from_args<I, T>(_args: I) -> i32
where
    I: IntoIterator<Item = T>,
    T: Into<OsString> + Clone,
{
    0
}
