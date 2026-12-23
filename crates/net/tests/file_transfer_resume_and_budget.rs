//! End-to-end QUIC file transfer tests: mid-stream drop resume, BLAKE3 integrity, sanitization, and input latency budget.
#![allow(clippy::unwrap_used)]

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use driftpad_net::{DeviceIdentity, PairingGate, QuicEndpoint, TrustStore, TrustedPeer};
use driftpad_protocol::{MotionDatagram, ProtocolVersion};
use driftpad_transfer::{
    CHUNK_TAG_EOF, DEFAULT_FILE_CHUNK_BYTES, TransferAccept, TransferError, TransferOffer,
    TransferPacer, TransferPolicy, plan_outgoing_path, read_json_frame, receive_file_stream,
    send_file_stream, write_chunk_marker, write_data_chunk, write_json_frame,
};

/// Outer bound for network exchanges. QUIC keep-alives (500 ms) mean a
/// stalled stream or lost datagram never hits the idle timeout, so
/// without this a single dropped UDP packet would hang CI until the job
/// timeout instead of failing the test.
const TEST_TIMEOUT: Duration = Duration::from_secs(120);

async fn bounded<F: std::future::Future>(what: &str, fut: F) -> F::Output {
    tokio::time::timeout(TEST_TIMEOUT, fut)
        .await
        .unwrap_or_else(|_| panic!("{what} did not finish within {TEST_TIMEOUT:?}"))
}

/// Unique temp dir per test invocation. `process::id()` alone is not
/// enough: tests in one binary share a pid, and on Windows a leftover
/// directory from a crashed run (open handles block `remove_dir_all`)
/// plus pid reuse would hand the next run stale `.driftpad.part` state.
fn unique_temp_dir(tag: &str) -> PathBuf {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let dir = std::env::temp_dir().join(format!(
        "dp-{tag}-{}-{nanos}-{}",
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = std::fs::remove_dir_all(&dir);
    dir
}

/// p50 latency ceiling in microseconds. Strict on a developer machine,
/// relaxed on shared CI runners (debug build, parallel tests, Windows
/// timer granularity); still far below a real head-of-line-blocking
/// regression. Override with `DRIFTPAD_TEST_P50_BUDGET_US`.
fn p50_budget_us(local_us: u64) -> u64 {
    std::env::var("DRIFTPAD_TEST_P50_BUDGET_US")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or_else(|| {
            if std::env::var_os("CI").is_some() {
                local_us.max(50_000)
            } else {
                local_us
            }
        })
}

async fn make_pinned_pair() -> (
    QuicEndpoint,
    QuicEndpoint,
    driftpad_net::PeerConnection,
    driftpad_net::PeerConnection,
) {
    let server_id = DeviceIdentity::generate("ft-server").unwrap();
    let client_id = DeviceIdentity::generate("ft-client").unwrap();
    let s_trust = TrustStore::new();
    let c_trust = TrustStore::new();
    s_trust.pin_peer(TrustedPeer::new(
        client_id.fingerprint(),
        "ft-client".to_owned(),
    ));
    c_trust.pin_peer(TrustedPeer::new(
        server_id.fingerprint(),
        "ft-server".to_owned(),
    ));

    // Ephemeral ports: parallel tests must never collide on a fixed port.
    let addr: SocketAddr = "127.0.0.1:0".parse().unwrap();
    let s_ep = QuicEndpoint::bind(addr, server_id, s_trust, PairingGate::new()).unwrap();
    let s_addr = s_ep.local_addr().unwrap();
    let c_ep = QuicEndpoint::bind(addr, client_id, c_trust, PairingGate::new()).unwrap();

    let (s_conn, c_conn) = bounded("pinned connect", async {
        tokio::join!(s_ep.accept_pinned(), c_ep.connect_pinned(s_addr))
    })
    .await;
    (s_ep, c_ep, s_conn.unwrap(), c_conn.unwrap())
}

#[tokio::test]
async fn folder_transfer_survives_mid_stream_drop_and_resumes_with_blake3_verify() {
    let base = unique_temp_dir("resume");
    let src_dir = base.join("src_folder");
    let nested = src_dir.join("sub");
    let dst_dir = base.join("dst");
    std::fs::create_dir_all(&nested).unwrap();
    std::fs::create_dir_all(&dst_dir).unwrap();

    // Create a 1 MiB deterministic binary file
    let payload: Vec<u8> = (0..(1024 * 1024)).map(|i| (i % 251) as u8).collect();
    let src_file = nested.join("archive.bin");
    std::fs::write(&src_file, &payload).unwrap();

    let plans = plan_outgoing_path(&src_dir).await.unwrap();
    assert_eq!(plans.len(), 1);
    let (file_path, offer) = plans[0].clone();
    assert_eq!(offer.relative_path, "src_folder/sub/archive.bin");

    // Connection 1: send ~50% then abruptly drop connection (simulating Wi-Fi drop!)
    {
        let (s_ep, c_ep, s_conn, c_conn) = make_pinned_pair().await;
        let dst_clone = dst_dir.clone();
        let got_partial = std::sync::Arc::new(tokio::sync::Notify::new());
        let got_partial_rx = std::sync::Arc::clone(&got_partial);
        let recv_task = tokio::spawn(async move {
            let mut stream = s_conn.accept_file_stream().await.unwrap();
            receive_file_stream(
                &mut stream,
                &dst_clone,
                &TransferPolicy::default(),
                move |_rel_path, received, _total| {
                    if received >= 256 * 1024 {
                        got_partial_rx.notify_one();
                    }
                },
            )
            .await
        });

        let mut send_stream = c_conn.open_file_stream().await.unwrap();
        write_json_frame(&mut send_stream, &offer).await.unwrap();
        let accept: TransferAccept =
            bounded("read transfer accept", read_json_frame(&mut send_stream))
                .await
                .unwrap();
        assert!(accept.accepted);
        assert_eq!(accept.resume_offset, 0);

        // Send only first 512 KiB (half the file), wait until receiver has staged >=256 KiB,
        // then kill connection without EOF.
        for chunk in payload[..(512 * 1024)].chunks(DEFAULT_FILE_CHUNK_BYTES) {
            write_data_chunk(&mut send_stream, chunk).await.unwrap();
        }
        tokio::time::timeout(Duration::from_secs(30), got_partial.notified())
            .await
            .expect("receiver should stage partial bytes before drop");
        c_conn.close();
        c_ep.close();
        let first_res = bounded("truncated receive task", recv_task).await.unwrap();
        assert!(
            first_res.is_err(),
            "truncated connection must not finalize file"
        );
        s_ep.close();
    }

    let final_expected = dst_dir.join("src_folder").join("sub").join("archive.bin");
    assert!(
        !final_expected.exists(),
        "incomplete transfer must remain in .driftpad.part"
    );

    // Connection 2: resume from staged .driftpad.part and verify full BLAKE3 hash!
    {
        let (s_ep, c_ep, s_conn, c_conn) = make_pinned_pair().await;
        let dst_clone = dst_dir.clone();
        let (done_tx, done_rx) = tokio::sync::oneshot::channel::<()>();
        let recv_task = tokio::spawn(async move {
            let mut stream = s_conn.accept_file_stream().await.unwrap();
            let res = receive_file_stream(
                &mut stream,
                &dst_clone,
                &TransferPolicy::default(),
                |_, _, _| {},
            )
            .await;
            let _ = done_rx.await;
            drop(s_conn);
            res
        });

        let mut send_stream = c_conn.open_file_stream().await.unwrap();
        let pacer = TransferPacer::new();
        let receipt = bounded(
            "resumed file send",
            send_file_stream(&mut send_stream, &file_path, &offer, &pacer, |_| {}),
        )
        .await
        .unwrap();
        assert!(receipt.verified);
        assert_eq!(receipt.final_blake3_hex, offer.blake3_hex);
        let _ = done_tx.send(());

        let (final_path, resumed_from) = bounded("resumed receive task", recv_task)
            .await
            .unwrap()
            .unwrap();
        assert!(
            resumed_from > 0,
            "expected resume_offset > 0 from .driftpad.part, got 0"
        );
        assert_eq!(final_path, final_expected);
        assert_eq!(std::fs::read(&final_path).unwrap(), payload);

        c_conn.close();
        c_ep.close();
        s_ep.close();
    }

    let _ = std::fs::remove_dir_all(&base);
}

#[tokio::test]
async fn corrupted_stream_fails_blake3_and_deletes_partial_file() {
    let base = unique_temp_dir("corrupt");
    std::fs::create_dir_all(&base).unwrap();

    let (s_ep, c_ep, s_conn, c_conn) = make_pinned_pair().await;
    let dst = base.clone();
    let recv_task = tokio::spawn(async move {
        let mut stream = s_conn.accept_file_stream().await.unwrap();
        receive_file_stream(&mut stream, &dst, &TransferPolicy::default(), |_, _, _| {}).await
    });

    let mut good_bytes = vec![0x42u8; 64 * 1024];
    let good_hash = blake3::hash(&good_bytes).to_hex().to_string();
    let offer = TransferOffer {
        transfer_id_hex: "00112233445566778899aabbccddeeff".to_owned(),
        relative_path: "corrupt.bin".to_owned(),
        total_bytes: good_bytes.len() as u64,
        blake3_hex: good_hash,
        chunk_bytes: DEFAULT_FILE_CHUNK_BYTES as u32,
    };

    let mut send_stream = c_conn.open_file_stream().await.unwrap();
    write_json_frame(&mut send_stream, &offer).await.unwrap();
    let accept: TransferAccept = bounded("read transfer accept", read_json_frame(&mut send_stream))
        .await
        .unwrap();
    assert!(accept.accepted);

    // Flip 1 byte in flight
    good_bytes[100] ^= 0xFF;
    for chunk in good_bytes.chunks(DEFAULT_FILE_CHUNK_BYTES) {
        write_data_chunk(&mut send_stream, chunk).await.unwrap();
    }
    write_chunk_marker(&mut send_stream, CHUNK_TAG_EOF)
        .await
        .unwrap();

    let err = bounded("corrupt receive task", recv_task)
        .await
        .unwrap()
        .unwrap_err();
    assert!(matches!(err, TransferError::HashMismatch));
    assert!(!base.join("corrupt.bin").exists());
    assert!(!base.join("corrupt.bin.driftpad.part").exists());

    c_conn.close();
    c_ep.close();
    s_ep.close();
    let _ = std::fs::remove_dir_all(&base);
}

#[tokio::test]
async fn traversal_and_reserved_filenames_are_rejected_remotely() {
    let base = unique_temp_dir("trav");
    std::fs::create_dir_all(&base).unwrap();

    for bad_path in ["../escape.exe", "sub/NUL.txt"] {
        let (s_ep, c_ep, s_conn, c_conn) = make_pinned_pair().await;
        let dst = base.clone();
        let (done_tx, done_rx) = tokio::sync::oneshot::channel::<()>();
        let recv_task = tokio::spawn(async move {
            let mut stream = s_conn.accept_file_stream().await.unwrap();
            let res =
                receive_file_stream(&mut stream, &dst, &TransferPolicy::default(), |_, _, _| {})
                    .await;
            let _ = done_rx.await;
            drop(s_conn);
            res
        });

        let mut send_stream = c_conn.open_file_stream().await.unwrap();
        let offer = TransferOffer {
            transfer_id_hex: "deadbeef".to_owned(),
            relative_path: bad_path.to_owned(),
            total_bytes: 16,
            blake3_hex: blake3::hash(&[0u8; 16]).to_hex().to_string(),
            chunk_bytes: 4096,
        };
        write_json_frame(&mut send_stream, &offer).await.unwrap();
        let accept: TransferAccept =
            bounded("read transfer accept", read_json_frame(&mut send_stream))
                .await
                .unwrap();
        assert!(!accept.accepted);
        let _ = done_tx.send(());
        assert!(matches!(
            bounded("traversal receive task", recv_task).await.unwrap(),
            Err(TransferError::UnsafePath)
        ));

        c_conn.close();
        c_ep.close();
        s_ep.close();
    }
    let _ = std::fs::remove_dir_all(&base);
}

#[tokio::test]
async fn input_latency_stays_in_budget_during_concurrent_file_transfer() {
    let base = unique_temp_dir("budget");
    std::fs::create_dir_all(&base).unwrap();
    let src_file = base.join("big.bin");
    let dst_dir = base.join("out");
    std::fs::create_dir_all(&dst_dir).unwrap();

    // 3 MiB file transfer concurrent with 150 real QUIC motion datagram echoes
    let data = vec![0x5Au8; 3 * 1024 * 1024];
    std::fs::write(&src_file, &data).unwrap();
    let (_, offer) = plan_outgoing_path(&src_file).await.unwrap().pop().unwrap();

    let (s_ep, c_ep, s_conn, c_conn) = make_pinned_pair().await;
    let s_conn = Arc::new(s_conn);
    let c_conn = Arc::new(c_conn);

    // Server: receive file + echo 150 motion datagrams concurrently
    let s_file = Arc::clone(&s_conn);
    let dst_clone = dst_dir.clone();
    let srv_file_task = tokio::spawn(async move {
        let mut stream = s_file.accept_file_stream().await.unwrap();
        receive_file_stream(
            &mut stream,
            &dst_clone,
            &TransferPolicy::default(),
            |_, _, _| {},
        )
        .await
        .unwrap()
    });

    let s_dg = Arc::clone(&s_conn);
    let srv_dg_task = tokio::spawn(async move {
        // Echo until the client closes. Counting exactly 150 would break
        // if the client resends after a lost datagram: the extra copy
        // would consume the budget and later echoes would never be sent.
        while let Ok(dg) = s_dg.recv_motion_datagram().await {
            if s_dg.send_motion_datagram(&dg).is_err() {
                break;
            }
        }
    });

    // Client: send 3 MiB file paced with active input while measuring datagram RTT
    let pacer = Arc::new(TransferPacer::new());
    pacer.update_link_metrics(300, 300, true);
    let c_file = Arc::clone(&c_conn);
    let pacer_clone = Arc::clone(&pacer);
    let cli_file_task = tokio::spawn(async move {
        let mut stream = c_file.open_file_stream().await.unwrap();
        send_file_stream(&mut stream, &src_file, &offer, &pacer_clone, |_| {})
            .await
            .unwrap()
    });

    let mut rtts_us = Vec::with_capacity(150);
    for i in 0..150u32 {
        let dg = MotionDatagram {
            version: ProtocolVersion::current(),
            seq: i + 1,
            acc_x: i64::from(i),
            acc_y: -i64::from(i),
            acc_scroll_x: 0,
            acc_scroll_y: 0,
        };
        let t0 = Instant::now();
        // Datagrams are unreliable by design: resend on timeout instead
        // of hanging forever on one lost loopback packet (keep-alives
        // defeat the QUIC idle timeout). Discard stale duplicate echoes
        // from an earlier resend. RTT is measured from the first send.
        let mut resends = 0;
        c_conn.send_motion_datagram(&dg).unwrap();
        loop {
            match tokio::time::timeout(Duration::from_secs(2), c_conn.recv_motion_datagram()).await
            {
                Ok(Ok(echoed)) if echoed.seq == dg.seq => break,
                Ok(Ok(_stale)) => {} // Duplicate echo of an earlier seq.
                Ok(Err(e)) => panic!("motion datagram receive failed: {e}"),
                Err(_) => {
                    resends += 1;
                    assert!(resends <= 10, "datagram seq {} lost repeatedly", dg.seq);
                    c_conn.send_motion_datagram(&dg).unwrap();
                }
            }
        }
        let rtt = t0.elapsed().as_micros() as u64;
        pacer.update_link_metrics(300, rtt, true);
        rtts_us.push(rtt);
    }

    let receipt = bounded("concurrent file send", cli_file_task)
        .await
        .unwrap();
    assert!(receipt.verified);
    let _ = bounded("concurrent file receive", srv_file_task)
        .await
        .unwrap();

    rtts_us.sort_unstable();
    let p50_us = rtts_us[rtts_us.len() / 2];
    let p99_us = rtts_us[(rtts_us.len() * 99) / 100];
    let budget_us = p50_budget_us(5_000);
    assert!(
        p50_us < budget_us,
        "concurrent file transfer p50 input latency {p50_us} us exceeded {budget_us} us budget (p99={p99_us} us)"
    );

    // Closing the connections ends the echo task's receive loop.
    c_conn.close();
    s_conn.close();
    bounded("datagram echo task shutdown", srv_dg_task)
        .await
        .unwrap();
    c_ep.close();
    s_ep.close();
    let _ = std::fs::remove_dir_all(&base);
}
