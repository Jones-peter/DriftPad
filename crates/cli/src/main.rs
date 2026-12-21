//! Driftpad CLI control tool (`driftpad`).

use std::net::SocketAddr;
use std::path::Path;
use std::process::ExitCode;
use std::time::Duration;

use driftpad_daemon::{AuditLogger, DaemonCommand, IpcResponse, send_ipc_command, snapshot};
use driftpad_net::{
    DEFAULT_MAX_PAIRING_ATTEMPTS, DEFAULT_PAIRING_TTL_SECS, DeviceIdentity, PairingGate,
    QuicEndpoint, TrustStore, benchmark_loopback_quic, generate_pairing_code,
};
use driftpad_platform::{
    IpcEndpointConfig, default_data_dir, load_effective_policy, native_monitor_backend,
    probe_current_session, probe_service_privilege, system_policy_file_path,
};

#[derive(Debug, Clone, PartialEq, Eq)]
enum CliCommand {
    Version,
    Help,
    Status,
    Monitors,
    Doctor,
    Peers,
    Revoke(String),
    PairListen(String),
    PairConnect { addr: String, code: String },
    PlanTransfer(String),
    Policy,
    AuditExport(Option<String>),
    ServiceStatus,
    BenchLink,
}

fn parse_args(args: &[String]) -> Result<CliCommand, String> {
    match args.first().map(String::as_str) {
        None | Some("--help") | Some("-h") => Ok(CliCommand::Help),
        Some("--version") | Some("-V") => Ok(CliCommand::Version),
        Some("status") => Ok(CliCommand::Status),
        Some("monitors") => Ok(CliCommand::Monitors),
        Some("doctor") => Ok(CliCommand::Doctor),
        Some("peers") => Ok(CliCommand::Peers),
        Some("revoke") => match args.get(1) {
            Some(peer_id) if !peer_id.is_empty() => Ok(CliCommand::Revoke(peer_id.clone())),
            _ => Err("usage: driftpad revoke <peer-id-hex>".to_owned()),
        },
        Some("pair-listen") => {
            let bind = args
                .get(1)
                .cloned()
                .unwrap_or_else(|| "0.0.0.0:24800".to_owned());
            Ok(CliCommand::PairListen(bind))
        }
        Some("pair-connect") => match (args.get(1), args.get(2)) {
            (Some(addr), Some(code)) => Ok(CliCommand::PairConnect {
                addr: addr.clone(),
                code: code.clone(),
            }),
            _ => Err("usage: driftpad pair-connect <ip:port> <6-digit-code>".to_owned()),
        },
        Some("plan-transfer") => match args.get(1) {
            Some(path) if !path.is_empty() => Ok(CliCommand::PlanTransfer(path.clone())),
            _ => Err("usage: driftpad plan-transfer <file-or-folder>".to_owned()),
        },
        Some("policy") => Ok(CliCommand::Policy),
        Some("audit-export") => Ok(CliCommand::AuditExport(args.get(1).cloned())),
        Some("service-status") => Ok(CliCommand::ServiceStatus),
        Some("bench-link") => Ok(CliCommand::BenchLink),
        Some(unknown) => Err(format!("unknown command: {unknown}")),
    }
}

#[tokio::main]
async fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let cmd = match parse_args(&args) {
        Ok(c) => c,
        Err(msg) => {
            eprintln!("{msg}");
            print_usage();
            return ExitCode::FAILURE;
        }
    };

    match cmd {
        CliCommand::Version => {
            let info = snapshot();
            println!(
                "driftpad {} (protocol v{})",
                info.version, info.protocol_version
            );
            ExitCode::SUCCESS
        }
        CliCommand::Help => {
            print_usage();
            ExitCode::SUCCESS
        }
        CliCommand::Status => cmd_status().await,
        CliCommand::Monitors => cmd_monitors(),
        CliCommand::Doctor => cmd_doctor(),
        CliCommand::Peers => cmd_peers(),
        CliCommand::Revoke(peer_id) => cmd_revoke(&peer_id),
        CliCommand::PairListen(bind_str) => cmd_pair_listen(&bind_str).await,
        CliCommand::PairConnect { addr, code } => cmd_pair_connect(&addr, &code).await,
        CliCommand::PlanTransfer(path) => cmd_plan_transfer(&path).await,
        CliCommand::Policy => cmd_policy(),
        CliCommand::AuditExport(out_path) => cmd_audit_export(out_path.as_deref()),
        CliCommand::ServiceStatus => cmd_service_status(),
        CliCommand::BenchLink => cmd_bench_link().await,
    }
}

fn print_usage() {
    let info = snapshot();
    println!("driftpad {}", info.version);
    println!(
        "usage: driftpad [status | monitors | doctor | peers | revoke <id> | pair-listen [addr] | pair-connect <addr> <code> | plan-transfer <path> | policy | audit-export [file] | service-status | bench-link | --version | --help]"
    );
}

async fn cmd_status() -> ExitCode {
    let config = IpcEndpointConfig::default_for_user();
    if let Ok(token) = config.read_token()
        && let Ok(IpcResponse::Status {
            version,
            protocol_version,
            role,
            state,
            pairing_open,
        }) = send_ipc_command(&config, token, DaemonCommand::GetStatus).await
    {
        println!(
            "daemon={version} protocol=v{protocol_version} role={role} state={state} pairing_open={pairing_open} ipc=connected"
        );
        return ExitCode::SUCCESS;
    }

    let info = snapshot();
    println!(
        "daemon={} protocol=v{} role={:?} state={:?} ipc=offline",
        info.version, info.protocol_version, info.role, info.state
    );
    ExitCode::SUCCESS
}

fn cmd_monitors() -> ExitCode {
    match native_monitor_backend() {
        Ok(backend) => match backend.monitors() {
            Ok(list) => {
                println!("monitors={}", list.len());
                for m in list {
                    println!(
                        "  id={} {}x{} @ ({},{}) scale={}%",
                        m.id.0, m.phys_width, m.phys_height, m.phys_x, m.phys_y, m.scale_percent
                    );
                }
                ExitCode::SUCCESS
            }
            Err(err) => {
                eprintln!("failed to query monitors: {err}");
                ExitCode::FAILURE
            }
        },
        Err(err) => {
            eprintln!("native monitor backend unavailable: {err}");
            ExitCode::FAILURE
        }
    }
}

fn cmd_doctor() -> ExitCode {
    let report = probe_current_session();
    println!("os={} session={:?}", report.os, report.session);
    println!("compositor={}", report.compositor_detail);
    println!(
        "capabilities capture={} inject={} clipboard={} native_drag={}",
        report.can_capture_input,
        report.can_inject_input,
        report.can_sync_clipboard,
        report.can_native_drag
    );
    for perm in &report.required_permissions {
        println!("required_permission: {perm}");
    }
    for note in &report.notes {
        println!("note: {note}");
    }
    ExitCode::SUCCESS
}

fn cmd_peers() -> ExitCode {
    let dir = default_data_dir();
    match TrustStore::load_from_dir(&dir) {
        Ok(store) => {
            let peers = store.list_peers();
            println!("peers={}", peers.len());
            for p in peers {
                println!(
                    "  id={} name={} revoked={}",
                    p.peer_id_hex, p.display_name, p.revoked
                );
            }
            ExitCode::SUCCESS
        }
        Err(err) => {
            eprintln!("failed to load trust store: {err}");
            ExitCode::FAILURE
        }
    }
}

fn cmd_revoke(peer_id_hex: &str) -> ExitCode {
    let dir = default_data_dir();
    let store = match TrustStore::load_from_dir(&dir) {
        Ok(s) => s,
        Err(err) => {
            eprintln!("failed to load trust store: {err}");
            return ExitCode::FAILURE;
        }
    };
    if !store.revoke_by_peer_id_hex(peer_id_hex) {
        eprintln!("peer not found: {peer_id_hex}");
        return ExitCode::FAILURE;
    }
    if let Err(err) = store.save_to_dir(&dir) {
        eprintln!("failed to save trust store: {err}");
        return ExitCode::FAILURE;
    }
    println!("revoked peer {peer_id_hex}");
    ExitCode::SUCCESS
}

async fn cmd_pair_listen(bind_str: &str) -> ExitCode {
    let bind_addr: SocketAddr = match bind_str.parse() {
        Ok(a) => a,
        Err(err) => {
            eprintln!("invalid bind address '{bind_str}': {err}");
            return ExitCode::FAILURE;
        }
    };
    let dir = default_data_dir();
    let identity = match DeviceIdentity::load_or_generate(&dir, "driftpad-host") {
        Ok(id) => id,
        Err(err) => {
            eprintln!("identity error: {err}");
            return ExitCode::FAILURE;
        }
    };
    let trust = match TrustStore::load_from_dir(&dir) {
        Ok(t) => t,
        Err(err) => {
            eprintln!("trust store error: {err}");
            return ExitCode::FAILURE;
        }
    };
    let gate = PairingGate::new();
    let code = match generate_pairing_code() {
        Ok(c) => c,
        Err(err) => {
            eprintln!("pairing code error: {err}");
            return ExitCode::FAILURE;
        }
    };
    if let Err(err) = gate.open(
        &code,
        Duration::from_secs(DEFAULT_PAIRING_TTL_SECS),
        DEFAULT_MAX_PAIRING_ATTEMPTS,
    ) {
        eprintln!("pairing gate error: {err}");
        return ExitCode::FAILURE;
    }

    let ep = match QuicEndpoint::bind(bind_addr, identity, trust.clone(), gate) {
        Ok(e) => e,
        Err(err) => {
            eprintln!("QUIC bind error: {err}");
            return ExitCode::FAILURE;
        }
    };
    println!("Pairing listening on {bind_addr}. One-time code: {code} (expires in 60s)");
    match ep.accept_pairing().await {
        Ok(peer) => {
            let _ = trust.save_to_dir(&dir);
            println!(
                "Paired and pinned peer {} ({})",
                peer.display_name, peer.peer_id_hex
            );
            ep.close();
            ExitCode::SUCCESS
        }
        Err(err) => {
            eprintln!("pairing failed: {err}");
            ep.close();
            ExitCode::FAILURE
        }
    }
}

async fn cmd_pair_connect(addr_str: &str, code: &str) -> ExitCode {
    let remote_addr: SocketAddr = match addr_str.parse() {
        Ok(a) => a,
        Err(err) => {
            eprintln!("invalid remote address '{addr_str}': {err}");
            return ExitCode::FAILURE;
        }
    };
    let dir = default_data_dir();
    let identity = match DeviceIdentity::load_or_generate(&dir, "driftpad-client") {
        Ok(id) => id,
        Err(err) => {
            eprintln!("identity error: {err}");
            return ExitCode::FAILURE;
        }
    };
    let trust = match TrustStore::load_from_dir(&dir) {
        Ok(t) => t,
        Err(err) => {
            eprintln!("trust store error: {err}");
            return ExitCode::FAILURE;
        }
    };
    let bind_addr: SocketAddr = match "0.0.0.0:0".parse() {
        Ok(a) => a,
        Err(_) => return ExitCode::FAILURE,
    };
    let ep = match QuicEndpoint::bind(bind_addr, identity, trust.clone(), PairingGate::new()) {
        Ok(e) => e,
        Err(err) => {
            eprintln!("QUIC bind error: {err}");
            return ExitCode::FAILURE;
        }
    };
    match ep.connect_and_pair(remote_addr, code).await {
        Ok(peer) => {
            let _ = trust.save_to_dir(&dir);
            println!(
                "Paired and pinned peer {} ({})",
                peer.display_name, peer.peer_id_hex
            );
            ep.close();
            ExitCode::SUCCESS
        }
        Err(err) => {
            eprintln!("pairing failed: {err}");
            ep.close();
            ExitCode::FAILURE
        }
    }
}

async fn cmd_plan_transfer(path_str: &str) -> ExitCode {
    match driftpad_transfer::plan_outgoing_path(Path::new(path_str)).await {
        Ok(plans) => {
            println!("planned_files={}", plans.len());
            for (_, offer) in plans {
                println!(
                    "  {} ({} bytes) blake3={}",
                    offer.relative_path,
                    offer.total_bytes,
                    &offer.blake3_hex[..16]
                );
            }
            ExitCode::SUCCESS
        }
        Err(err) => {
            eprintln!("plan-transfer failed: {err}");
            ExitCode::FAILURE
        }
    }
}

fn cmd_policy() -> ExitCode {
    let dir = default_data_dir();
    let policy = load_effective_policy(&dir);
    let locked = policy.locked_setting_keys();
    println!("policy_source={}", policy.source);
    println!("system_policy_path={}", system_policy_file_path().display());
    println!("locked_count={}", locked.len());
    for key in locked {
        println!("  locked: {key}");
    }
    ExitCode::SUCCESS
}

fn cmd_audit_export(out_path: Option<&str>) -> ExitCode {
    let dir = default_data_dir();
    let logger = AuditLogger::new(dir);
    match logger.export_json_pretty() {
        Ok((json, count, valid)) => {
            if let Some(path) = out_path {
                if let Err(err) = std::fs::write(path, &json) {
                    eprintln!("failed to write audit export to {path}: {err}");
                    return ExitCode::FAILURE;
                }
                println!("exported {count} audit record(s) to {path} (chain_valid={valid})");
            } else {
                println!("{json}");
            }
            ExitCode::SUCCESS
        }
        Err(err) => {
            eprintln!("audit-export failed: {err}");
            ExitCode::FAILURE
        }
    }
}

fn cmd_service_status() -> ExitCode {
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

async fn cmd_bench_link() -> ExitCode {
    match benchmark_loopback_quic(500).await {
        Ok(stats) => {
            println!(
                "quic-loopback samples={} p50={}us p99={}us max={}us",
                stats.samples, stats.p50_us, stats.p99_us, stats.max_us
            );
            ExitCode::SUCCESS
        }
        Err(err) => {
            eprintln!("bench-link failed: {err}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{CliCommand, parse_args};

    #[test]
    fn parses_known_and_unknown_commands() {
        assert_eq!(parse_args(&[]), Ok(CliCommand::Help));
        assert_eq!(
            parse_args(&["--version".to_owned()]),
            Ok(CliCommand::Version)
        );
        assert_eq!(parse_args(&["status".to_owned()]), Ok(CliCommand::Status));
        assert_eq!(
            parse_args(&["monitors".to_owned()]),
            Ok(CliCommand::Monitors)
        );
        assert_eq!(
            parse_args(&["bench-link".to_owned()]),
            Ok(CliCommand::BenchLink)
        );
        assert!(parse_args(&["bogus".to_owned()]).is_err());
    }
}
