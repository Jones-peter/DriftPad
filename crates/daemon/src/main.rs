//! Headless Driftpad daemon binary (`driftpadd`).

use std::process::ExitCode;

use driftpad_daemon::{
    DaemonIpcState, LogLevel, init_logging_for_data_dir, log_line, serve_one_ipc_request, snapshot,
};
use driftpad_net::{PairingGate, TrustStore};
use driftpad_platform::{
    IpcEndpointConfig, LocalIpcListener, default_data_dir, probe_service_privilege,
};

#[tokio::main]
async fn main() -> ExitCode {
    let info = snapshot();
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
        Some("--service-check") => {
            let svc = probe_service_privilege();
            println!(
                "service={} os={} elevated={} session={} console_session={} uac_capable={}",
                svc.service_name,
                svc.os,
                svc.is_elevated,
                svc.current_session_id,
                svc.active_console_session_id,
                svc.can_access_uac_and_lock_screen
            );
            println!("install_hint: {}", svc.install_hint);
            ExitCode::SUCCESS
        }
        Some("run") | Some("--service") | Some("--session-helper") => run_daemon().await,
        Some(other) => {
            eprintln!("unknown argument: {other}");
            eprintln!(
                "usage: driftpadd [--version | --check | --service-check | --service | --session-helper | run]"
            );
            ExitCode::FAILURE
        }
    }
}

async fn run_daemon() -> ExitCode {
    let data_dir = default_data_dir();
    // Structured file logging: <data_dir>/logs/driftpad.log, size-rotated,
    // level via DRIFTPAD_LOG (default info). See crates/daemon/src/logging.rs.
    init_logging_for_data_dir(&data_dir);
    log_line(
        LogLevel::Info,
        "driftpadd",
        &format!("starting (data_dir={})", data_dir.display()),
    );
    let config = IpcEndpointConfig::default_for_user();
    let token = match config.load_or_create_token() {
        Ok(tok) => tok,
        Err(err) => {
            log_line(
                LogLevel::Error,
                "driftpadd",
                &format!("failed to initialize local IPC token: {err}"),
            );
            return ExitCode::FAILURE;
        }
    };
    let trust_store = match TrustStore::load_from_dir(&data_dir) {
        Ok(store) => store,
        Err(err) => {
            log_line(
                LogLevel::Error,
                "driftpadd",
                &format!("failed to load trust store: {err}"),
            );
            return ExitCode::FAILURE;
        }
    };
    let state = DaemonIpcState::new(&token, trust_store, PairingGate::new());
    let mut listener = match LocalIpcListener::bind(&config) {
        Ok(l) => l,
        Err(err) => {
            log_line(
                LogLevel::Error,
                "driftpadd",
                &format!("failed to bind local IPC listener: {err}"),
            );
            return ExitCode::FAILURE;
        }
    };

    log_line(
        LogLevel::Info,
        "driftpadd",
        &format!("listening on local IPC ({})", config.address),
    );
    loop {
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {
                log_line(LogLevel::Info, "driftpadd", "shutting down cleanly (ctrl-c)");
                return ExitCode::SUCCESS;
            }
            res = serve_one_ipc_request(&mut listener, &state) => {
                if let Err(err) = res {
                    log_line(LogLevel::Warn, "driftpadd", &format!("IPC request error: {err}"));
                }
            }
        }
    }
}
