//! Driftpad CLI control tool (`driftpad`).

use std::net::SocketAddr;
use std::path::Path;
use std::process::ExitCode;
use std::time::Duration;

use driftpad_daemon::config::ConfigCheck;
use driftpad_daemon::{
    AuditLogger, DaemonCommand, IpcResponse, check_config_file, send_ipc_command, snapshot,
};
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
    Doctor { json: bool },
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
        Some("doctor") => match args.get(1).map(String::as_str) {
            None => Ok(CliCommand::Doctor { json: false }),
            Some("--json") => Ok(CliCommand::Doctor { json: true }),
            Some(other) => Err(format!(
                "unknown doctor option: {other} (usage: driftpad doctor [--json])"
            )),
        },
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
        CliCommand::Doctor { json } => cmd_doctor(json),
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
        "usage: driftpad [status | monitors | doctor [--json] | peers | revoke <id> | pair-listen [addr] | pair-connect <addr> <code> | plan-transfer <path> | policy | audit-export [file] | service-status | bench-link | --version | --help]"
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
            health,
        }) = send_ipc_command(&config, token, DaemonCommand::GetStatus).await
    {
        println!(
            "daemon={version} protocol=v{protocol_version} role={role} state={state} pairing_open={pairing_open} ipc=connected"
        );
        println!(
            "health uptime_secs={} paired_peers={} revoked_peers={} quic_listening={} input_motion={} input_keys={} input_buttons={} input_control={}",
            health.uptime_secs,
            health.paired_peers,
            health.revoked_peers,
            health.quic_listening,
            health.input_motion_datagrams,
            health.input_key_events,
            health.input_button_events,
            health.input_control_messages
        );
        // Keyboard path stages: captured/forwarded on the controlling
        // machine, received/injected on the controlled machine. Whichever
        // stage stops counting is where a dead remote keyboard broke.
        println!(
            "keyboard captured={} forwarded={} dropped_link={} received={} injected={} inject_failures={}",
            health.keys_captured,
            health.keys_forwarded,
            health.keys_dropped_link,
            health.keys_received,
            health.keys_injected,
            health.key_inject_failures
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

/// One doctor check line: `pass` / `warn` / `fail` / `unknown`.
#[derive(Debug, Clone, PartialEq, Eq)]
struct DoctorCheck {
    name: &'static str,
    status: &'static str,
    detail: String,
}

fn check(name: &'static str, ok: bool, detail: String) -> DoctorCheck {
    DoctorCheck {
        name,
        status: if ok { "pass" } else { "warn" },
        detail,
    }
}

/// Builds the full doctor report. Pure-ish (reads local state only, binds
/// one UDP probe socket and immediately drops it) so it is safe to run
/// while Driftpad is running — a busy listen port is a warning, not a
/// failure, because the desktop app itself may hold it.
fn doctor_checks() -> Vec<DoctorCheck> {
    let report = probe_current_session();
    let svc = probe_service_privilege();
    let dir = default_data_dir();
    let mut checks = vec![
        check(
            "session",
            report.can_capture_input || report.can_inject_input,
            format!(
                "os={} session={:?} compositor={}",
                report.os, report.session, report.compositor_detail
            ),
        ),
        check(
            "capture_input",
            report.can_capture_input,
            if report.can_capture_input {
                "this machine can share its mouse/keyboard".to_owned()
            } else {
                "cannot capture local input (see required_permissions)".to_owned()
            },
        ),
        check(
            "inject_input",
            report.can_inject_input,
            if report.can_inject_input {
                "this machine can be controlled by a paired peer".to_owned()
            } else {
                "cannot inject remote input (see required_permissions)".to_owned()
            },
        ),
        check(
            "clipboard",
            report.can_sync_clipboard,
            format!("clipboard sync available={}", report.can_sync_clipboard),
        ),
        DoctorCheck {
            name: "native_drag",
            status: "unknown",
            detail: "native cross-edge drag is not implemented on any platform; use Drop Shelf / send-files".to_owned(),
        },
    ];

    if report.required_permissions.is_empty() {
        checks.push(check(
            "permissions",
            true,
            "no outstanding OS permissions reported".to_owned(),
        ));
    } else {
        for perm in &report.required_permissions {
            checks.push(DoctorCheck {
                name: "permissions",
                status: "warn",
                detail: format!("required: {perm}"),
            });
        }
    }
    for note in &report.notes {
        checks.push(DoctorCheck {
            name: "platform_note",
            status: "unknown",
            detail: note.clone(),
        });
    }

    // Data dir writability (config, trust store, audit log, logs live here).
    let writable = std::fs::create_dir_all(&dir).is_ok() && {
        let probe = dir.join(".doctor-write-probe");
        let ok = std::fs::write(&probe, b"ok").is_ok();
        let _ = std::fs::remove_file(&probe);
        ok
    };
    checks.push(DoctorCheck {
        name: "data_dir",
        status: if writable { "pass" } else { "fail" },
        detail: format!("{} writable={writable}", dir.display()),
    });

    let listen_port = match check_config_file(&dir) {
        ConfigCheck::Missing => {
            checks.push(check(
                "config",
                true,
                "no config.json yet; defaults (UDP 24800) will be generated".to_owned(),
            ));
            24800
        }
        ConfigCheck::Ok {
            config_schema,
            listen_port,
        } => {
            checks.push(check(
                "config",
                true,
                format!("config.json ok schema={config_schema} listen_port={listen_port}"),
            ));
            listen_port
        }
        ConfigCheck::Invalid(reason) => {
            checks.push(DoctorCheck {
                name: "config",
                status: "fail",
                detail: reason,
            });
            24800
        }
    };

    match TrustStore::load_from_dir(&dir) {
        Ok(store) => {
            let peers = store.list_peers();
            let revoked = peers.iter().filter(|p| p.revoked).count();
            checks.push(check(
                "trust_store",
                true,
                format!(
                    "paired_peers={} revoked_peers={revoked}",
                    peers.len() - revoked
                ),
            ));
        }
        Err(err) => checks.push(DoctorCheck {
            name: "trust_store",
            status: "fail",
            detail: format!("cannot load trust store: {err}"),
        }),
    }

    // UDP listen-port probe + firewall guidance. We cannot read the OS
    // firewall rule set portably without elevation, so report UNKNOWN
    // with the exact rule the user/admin must allow.
    match std::net::UdpSocket::bind(("0.0.0.0", listen_port)) {
        Ok(socket) => {
            drop(socket);
            checks.push(check(
                "listen_port",
                true,
                format!("UDP {listen_port} is free to bind"),
            ));
        }
        Err(err) => checks.push(DoctorCheck {
            name: "listen_port",
            status: "warn",
            detail: format!(
                "UDP {listen_port} not bindable ({err}); Driftpad may already be running, or another app holds it"
            ),
        }),
    }
    checks.push(DoctorCheck {
        name: "firewall",
        status: "unknown",
        detail: format!(
            "allow inbound UDP {listen_port} (QUIC) and UDP 24801 (LAN discovery) in the OS firewall; doctor cannot verify firewall rules without elevation"
        ),
    });

    checks.push(check(
        "privilege",
        true,
        format!(
            "elevated={} session={} console_session={} uac_lock_screen={} service={}",
            svc.is_elevated,
            svc.current_session_id,
            svc.active_console_session_id,
            svc.can_access_uac_and_lock_screen,
            svc.service_name
        ),
    ));
    if !svc.can_access_uac_and_lock_screen {
        checks.push(DoctorCheck {
            name: "privilege_note",
            status: "unknown",
            detail: "lock screen / elevated windows (Windows UAC) need the optional service + session helper (see service-status)".to_owned(),
        });
    }

    let policy = load_effective_policy(&dir);
    checks.push(check(
        "policy",
        true,
        format!(
            "source={} locked_settings={}",
            policy.source,
            policy.locked_setting_keys().len()
        ),
    ));
    checks.push(DoctorCheck {
        name: "log_file",
        status: "unknown",
        detail: format!(
            "{} (level via DRIFTPAD_LOG, size-rotated)",
            dir.join("logs").join("driftpad.log").display()
        ),
    });
    checks
}

fn cmd_doctor(json: bool) -> ExitCode {
    let checks = doctor_checks();
    let failed = checks.iter().filter(|c| c.status == "fail").count();
    let warned = checks.iter().filter(|c| c.status == "warn").count();
    if json {
        let payload = serde_json::json!({
            "ok": failed == 0,
            "failures": failed,
            "warnings": warned,
            "checks": checks.iter().map(|c| serde_json::json!({
                "name": c.name, "status": c.status, "detail": c.detail
            })).collect::<Vec<_>>(),
        });
        println!("{payload}");
    } else {
        for c in &checks {
            println!("[{}] {}: {}", c.status.to_uppercase(), c.name, c.detail);
        }
        println!(
            "doctor: {} check(s), {failed} failure(s), {warned} warning(s)",
            checks.len()
        );
    }
    if failed == 0 {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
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
        assert_eq!(
            parse_args(&["doctor".to_owned()]),
            Ok(CliCommand::Doctor { json: false })
        );
        assert_eq!(
            parse_args(&["doctor".to_owned(), "--json".to_owned()]),
            Ok(CliCommand::Doctor { json: true })
        );
        assert!(parse_args(&["doctor".to_owned(), "--bogus".to_owned()]).is_err());
        assert!(parse_args(&["revoke".to_owned()]).is_err());
        assert!(parse_args(&["bogus".to_owned()]).is_err());
    }
}
