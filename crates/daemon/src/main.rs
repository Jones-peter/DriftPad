//! Headless Driftpad daemon binary (`driftpadd`).

use std::process::ExitCode;

fn main() -> ExitCode {
    let info = driftpad_daemon::snapshot();
    let arg = std::env::args().nth(1);

    match arg.as_deref() {
        Some("--version") => {
            println!(
                "driftpadd {} (protocol v{})",
                info.version, info.protocol_version
            );
            ExitCode::SUCCESS
        }
        Some("--check") | None => {
            println!(
                "driftpadd {} ready (protocol v{}, role {:?}, state {:?})",
                info.version, info.protocol_version, info.role, info.state
            );
            ExitCode::SUCCESS
        }
        Some(other) => {
            eprintln!("unknown argument: {other}");
            eprintln!("usage: driftpadd [--version | --check]");
            ExitCode::FAILURE
        }
    }
}
