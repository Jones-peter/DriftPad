//! Driftpad CLI control tool (`driftpad`).

use std::process::ExitCode;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CliCommand {
    Version,
    Help,
    Status,
}

fn parse_command(arg: Option<&str>) -> Result<CliCommand, &str> {
    match arg {
        None | Some("--help") | Some("-h") => Ok(CliCommand::Help),
        Some("--version") | Some("-V") => Ok(CliCommand::Version),
        Some("status") => Ok(CliCommand::Status),
        Some(unknown) => Err(unknown),
    }
}

fn main() -> ExitCode {
    let info = driftpad_daemon::snapshot();
    let arg = std::env::args().nth(1);

    match parse_command(arg.as_deref()) {
        Ok(CliCommand::Version) => {
            println!(
                "driftpad {} (protocol v{})",
                info.version, info.protocol_version
            );
            ExitCode::SUCCESS
        }
        Ok(CliCommand::Help) => {
            println!("driftpad {}", info.version);
            println!("usage: driftpad [status | --version | --help]");
            ExitCode::SUCCESS
        }
        Ok(CliCommand::Status) => {
            println!(
                "daemon={} protocol=v{} role={:?} state={:?}",
                info.version, info.protocol_version, info.role, info.state
            );
            ExitCode::SUCCESS
        }
        Err(unknown) => {
            eprintln!("unknown command: {unknown}");
            eprintln!("usage: driftpad [status | --version | --help]");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{CliCommand, parse_command};

    #[test]
    fn parses_known_and_unknown_commands() {
        assert_eq!(parse_command(None), Ok(CliCommand::Help));
        assert_eq!(parse_command(Some("--version")), Ok(CliCommand::Version));
        assert_eq!(parse_command(Some("status")), Ok(CliCommand::Status));
        assert_eq!(parse_command(Some("bogus")), Err("bogus"));
    }
}
