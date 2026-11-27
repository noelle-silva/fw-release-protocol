//! `fw-release-protocol` binary entry point.

fn main() {
    std::process::exit(fw_release_protocol::cli::run_from_args(std::env::args_os()));
}
