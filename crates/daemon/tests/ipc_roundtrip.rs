//! Integration test verifying authenticated local IPC (Named Pipe on Windows, Unix Socket on Unix).
#![allow(clippy::unwrap_used)]

use driftpad_daemon::{
    DaemonCommand, DaemonIpcState, IpcResponse, send_ipc_command, serve_one_ipc_request,
};
use driftpad_net::{PairingGate, TrustStore};
use driftpad_platform::{IpcEndpointConfig, LocalIpcListener};

/// Bound each IPC exchange so a wedged pipe/socket fails the test
/// instead of hanging CI until the job timeout.
async fn bounded<F: std::future::Future>(what: &str, fut: F) -> F::Output {
    tokio::time::timeout(std::time::Duration::from_secs(30), fut)
        .await
        .unwrap_or_else(|_| panic!("{what} did not finish within 30 s"))
}

#[tokio::test]
async fn authenticated_local_ipc_serves_commands_and_rejects_wrong_token() {
    // Unique per invocation, not just per pid: on Windows the endpoint is
    // a named pipe created with `first_pipe_instance(true)`, so a stale
    // pipe from a crashed run plus pid reuse would fail the bind; on Unix
    // a leftover socket/token dir would be reused.
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let unique = format!("ipc-test-{}-{nanos}", std::process::id());
    let temp_dir = std::env::temp_dir().join(&unique);
    let _ = std::fs::remove_dir_all(&temp_dir);
    let config = IpcEndpointConfig::for_test(&temp_dir, &unique);
    let token = config.load_or_create_token().unwrap();

    let state = DaemonIpcState::new(&token, TrustStore::new(), PairingGate::new());
    let mut listener = LocalIpcListener::bind(&config).unwrap();

    let server_task = tokio::spawn(async move {
        for _ in 0..3 {
            serve_one_ipc_request(&mut listener, &state).await.unwrap();
        }
    });

    // 1. Valid token -> GetStatus succeeds
    let status = bounded(
        "IPC GetStatus",
        send_ipc_command(&config, token.clone(), DaemonCommand::GetStatus),
    )
    .await
    .unwrap();
    assert!(matches!(
        status,
        IpcResponse::Status {
            protocol_version: 1,
            pairing_open: false,
            ..
        }
    ));

    // 2. Valid token -> OpenPairing returns 6-digit code
    let opened = bounded(
        "IPC OpenPairing",
        send_ipc_command(
            &config,
            token.clone(),
            DaemonCommand::OpenPairing { ttl_secs: 60 },
        ),
    )
    .await
    .unwrap();
    match opened {
        IpcResponse::PairingOpened { code, ttl_secs } => {
            assert_eq!(code.len(), 6);
            assert!(code.bytes().all(|b| b.is_ascii_digit()));
            assert_eq!(ttl_secs, 60);
        }
        other => panic!("expected PairingOpened, got {other:?}"),
    }

    // 3. Invalid bearer token -> Unauthorized
    let rejected = bounded(
        "IPC wrong-token GetStatus",
        send_ipc_command(
            &config,
            "wrong-token-value".to_owned(),
            DaemonCommand::GetStatus,
        ),
    )
    .await
    .unwrap();
    assert_eq!(rejected, IpcResponse::Unauthorized);

    bounded("IPC server task", server_task).await.unwrap();
    let _ = std::fs::remove_dir_all(&temp_dir);
}
