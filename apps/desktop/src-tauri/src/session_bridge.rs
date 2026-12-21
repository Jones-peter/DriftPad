//! Live QUIC Server input capture & Client input injection bridge for the Desktop app.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use driftpad_daemon::DaemonIpcState;
use driftpad_net::{DeviceIdentity, PeerConnection, PeerInboundEvent, QuicEndpoint};
use driftpad_platform::{
    RawInputEvent, native_cursor_position, native_input_capture, native_input_injection,
    native_monitor_backend,
};
use driftpad_protocol::{
    ControlFrame, FastControlMsg, MonitorId, MonitorSpec, MotionDatagram, ProtocolVersion,
    ScreenEdge,
};

const HID_LCTRL: u16 = 0xE0;
const HID_LSHIFT: u16 = 0xE1;
const HID_LALT: u16 = 0xE2;
const HID_RCTRL: u16 = 0xE4;
const HID_RSHIFT: u16 = 0xE5;
const HID_RALT: u16 = 0xE6;
const HID_ESC: u16 = 0x29;
const CORNER_DEAD_ZONE_PX: i32 = 12;

fn local_monitors_or_fallback() -> Vec<MonitorSpec> {
    if let Ok(backend) = native_monitor_backend()
        && let Ok(list) = backend.monitors()
        && !list.is_empty()
    {
        return list;
    }
    vec![MonitorSpec {
        id: MonitorId(1),
        phys_x: 0,
        phys_y: 0,
        phys_width: 1920,
        phys_height: 1080,
        scale_percent: 100,
    }]
}

/// Runs the live Client session: sends real monitors in `Hello`, receives QUIC motion datagrams
/// and ordered control frames, injects them via the OS backend, and notifies the server on return edge hits.
pub(crate) async fn run_client_session(mut conn: PeerConnection, identity: DeviceIdentity) {
    let local_monitors = local_monitors_or_fallback();
    let hello = ControlFrame::Hello {
        version: ProtocolVersion::current(),
        peer_id: identity.fingerprint().peer_id(),
        display_name: identity.display_name().to_owned(),
        monitors: local_monitors.clone(),
    };
    if conn.send_control(&hello).await.is_err() {
        return;
    }
    let _ = tokio::time::timeout(Duration::from_secs(5), conn.recv_control()).await;

    let Ok(mut injector) = native_input_injection() else {
        return;
    };

    let primary = local_monitors.first().copied().unwrap_or(MonitorSpec {
        id: MonitorId(1),
        phys_x: 0,
        phys_y: 0,
        phys_width: 1920,
        phys_height: 1080,
        scale_percent: 100,
    });

    let mut active_remote = false;
    let mut active_entry_seq: u64 = 0;
    let mut entry_edge = ScreenEdge::Left;
    let mut has_prev_motion = false;
    let mut last_seq: u32 = 0;
    let mut prev_x: i64 = 0;
    let mut prev_y: i64 = 0;
    let mut prev_sx: i32 = 0;
    let mut prev_sy: i32 = 0;
    let mut cur_x: i32 = 0;
    let mut cur_y: i32 = 0;

    loop {
        match conn.recv_next_input().await {
            Ok(PeerInboundEvent::Motion(d)) => {
                if !has_prev_motion {
                    has_prev_motion = true;
                    last_seq = d.seq;
                    prev_x = d.acc_x;
                    prev_y = d.acc_y;
                    prev_sx = d.acc_scroll_x;
                    prev_sy = d.acc_scroll_y;
                    continue;
                }
                if !MotionDatagram::is_newer_seq(d.seq, last_seq) {
                    continue;
                }
                let dx = (d.acc_x - prev_x).clamp(i32::MIN as i64, i32::MAX as i64) as i32;
                let dy = (d.acc_y - prev_y).clamp(i32::MIN as i64, i32::MAX as i64) as i32;
                let sdx = d.acc_scroll_x.wrapping_sub(prev_sx);
                let sdy = d.acc_scroll_y.wrapping_sub(prev_sy);
                last_seq = d.seq;
                prev_x = d.acc_x;
                prev_y = d.acc_y;
                prev_sx = d.acc_scroll_x;
                prev_sy = d.acc_scroll_y;

                if !active_remote {
                    continue;
                }
                if (dx != 0 || dy != 0)
                    && let Ok((mon_id, nx, ny)) = injector.move_cursor_delta(dx, dy)
                {
                    cur_x = nx;
                    cur_y = ny;
                    let hit_return = match entry_edge {
                        ScreenEdge::Left => nx <= 0 && dx < 0,
                        ScreenEdge::Right => {
                            nx >= (primary.phys_width as i32).saturating_sub(2) && dx > 0
                        }
                        ScreenEdge::Top => ny <= 0 && dy < 0,
                        ScreenEdge::Bottom => {
                            ny >= (primary.phys_height as i32).saturating_sub(2) && dy > 0
                        }
                    };
                    if hit_return {
                        let h = (primary.phys_height as i32).max(1);
                        let norm = ((ny.clamp(0, h) as u64) * 65535 / (h as u64)) as u16;
                        active_remote = false;
                        let _ = injector.release_all();
                        let _ = conn
                            .send_fast_control(FastControlMsg::EdgeHit {
                                entry_seq: active_entry_seq,
                                monitor_id: mon_id,
                                edge: entry_edge,
                                norm_pos_q16: norm,
                            })
                            .await;
                    }
                }
                if sdx != 0 || sdy != 0 {
                    let _ = injector.inject_scroll(sdx, sdy);
                }
            }
            Ok(PeerInboundEvent::Control(frame)) => match frame {
                ControlFrame::EnterScreen {
                    entry_seq,
                    monitor_id,
                    abs_x_px,
                    abs_y_px,
                    ..
                } => {
                    active_remote = true;
                    active_entry_seq = entry_seq;
                    has_prev_motion = false;
                    entry_edge = if abs_x_px <= 16 {
                        ScreenEdge::Left
                    } else {
                        ScreenEdge::Right
                    };
                    cur_x = abs_x_px;
                    cur_y = abs_y_px;
                    let target_mon = if local_monitors.iter().any(|m| m.id == monitor_id) {
                        monitor_id
                    } else {
                        primary.id
                    };
                    let _ = injector.warp_cursor(target_mon, abs_x_px, abs_y_px);
                    let _ = conn
                        .send_fast_control(FastControlMsg::EnterAck { entry_seq })
                        .await;
                }
                ControlFrame::LeaveScreen { .. } | ControlFrame::ReleaseAll => {
                    active_remote = false;
                    let _ = injector.release_all();
                }
                ControlFrame::KeyEvent { usage, pressed } => {
                    if active_remote {
                        let _ = injector.inject_key(usage, pressed);
                    }
                }
                ControlFrame::MouseButtonEvent {
                    button, pressed, ..
                } => {
                    if active_remote {
                        let _ = injector.inject_button(button, pressed);
                    }
                }
                ControlFrame::Heartbeat { sent_ms, .. } => {
                    let _ = conn
                        .send_fast_control(FastControlMsg::Heartbeat {
                            sent_ms,
                            echo_ms: sent_ms,
                        })
                        .await;
                }
                _ => {}
            },
            Err(_) => break,
        }
    }

    let _ = injector.release_all();
    let _ = (cur_x, cur_y);
}

/// Runs the live Server session: exchanges `Hello`, registers real remote monitors on the Desk canvas,
/// captures local OS input hooks, crosses onto the remote screen at the arranged edge, and forwards
/// mouse motion/scroll via QUIC datagrams and keys/buttons via Control Stream A.
pub(crate) async fn run_server_session(
    endpoint: QuicEndpoint,
    mut conn: PeerConnection,
    identity: DeviceIdentity,
    peer_id_hex: String,
    state: DaemonIpcState,
    stop_flag: Arc<AtomicBool>,
) -> Result<(String, Vec<MonitorSpec>), String> {
    let local_monitors = local_monitors_or_fallback();
    let my_hello = ControlFrame::Hello {
        version: ProtocolVersion::current(),
        peer_id: identity.fingerprint().peer_id(),
        display_name: identity.display_name().to_owned(),
        monitors: local_monitors.clone(),
    };
    conn.send_control(&my_hello)
        .await
        .map_err(|e| format!("failed to send Hello: {e}"))?;

    let remote_hello = tokio::time::timeout(Duration::from_secs(5), conn.recv_control())
        .await
        .map_err(|_| "timed out waiting for remote monitor info".to_owned())?
        .map_err(|e| format!("failed to read remote Hello: {e}"))?;

    let (remote_name, remote_monitors) = match remote_hello {
        ControlFrame::Hello {
            display_name,
            monitors,
            ..
        } => (display_name, monitors),
        _ => ("Remote PC".to_owned(), Vec::new()),
    };

    let fallback_remote = vec![MonitorSpec {
        id: MonitorId(1),
        phys_x: 0,
        phys_y: 0,
        phys_width: 1920,
        phys_height: 1080,
        scale_percent: 100,
    }];
    let effective_remote = if remote_monitors.is_empty() {
        fallback_remote
    } else {
        remote_monitors
    };

    state.register_remote_monitors(&peer_id_hex, &remote_name, &effective_remote);

    let local_primary = local_monitors[0];
    let remote_primary = effective_remote[0];
    let ret_name = remote_name.clone();
    let ret_mons = effective_remote.clone();

    tauri::async_runtime::spawn(async move {
        let Ok(mut capture) = native_input_capture() else {
            endpoint.close();
            return;
        };

        let mut is_remote = false;
        let mut entry_seq: u64 = 0;
        let mut motion_seq: u32 = 0;
        let mut acc_x: i64 = 0;
        let mut acc_y: i64 = 0;
        let mut acc_sx: i32 = 0;
        let mut acc_sy: i32 = 0;
        let mut ctrl_down = false;
        let mut alt_down = false;
        let mut shift_down = false;

        let mut tick = tokio::time::interval(Duration::from_millis(2));
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

        loop {
            if stop_flag.load(Ordering::Acquire) {
                break;
            }

            tokio::select! {
                _ = tick.tick() => {
                    while let Ok(Some(ev)) = capture.poll_event() {
                        match ev {
                            RawInputEvent::SessionDeactivated => {
                                if is_remote {
                                    is_remote = false;
                                    let _ = capture.set_suppression(false);
                                    let _ = conn.send_fast_control(FastControlMsg::ReleaseAll).await;
                                }
                            }
                            RawInputEvent::Key { usage, pressed } => {
                                match usage.0 {
                                    HID_LCTRL | HID_RCTRL => ctrl_down = pressed,
                                    HID_LALT | HID_RALT => alt_down = pressed,
                                    HID_LSHIFT | HID_RSHIFT => shift_down = pressed,
                                    HID_ESC if pressed && ctrl_down && alt_down && shift_down => {
                                        is_remote = false;
                                        let _ = capture.set_suppression(false);
                                        let _ = conn.send_fast_control(FastControlMsg::ReleaseAll).await;
                                        continue;
                                    }
                                    _ => {}
                                }
                                if is_remote {
                                    let _ = conn.send_fast_control(FastControlMsg::KeyEvent { usage, pressed }).await;
                                }
                            }
                            RawInputEvent::MouseButton { button, pressed } => {
                                if is_remote {
                                    let _ = conn.send_fast_control(FastControlMsg::MouseButtonEvent {
                                        button,
                                        pressed,
                                        monitor_id: remote_primary.id,
                                        abs_x_px: 0,
                                        abs_y_px: 0,
                                    }).await;
                                }
                            }
                            RawInputEvent::MouseWheel { dx, dy } => {
                                if is_remote {
                                    motion_seq = motion_seq.wrapping_add(1);
                                    acc_sx = acc_sx.wrapping_add(dx);
                                    acc_sy = acc_sy.wrapping_add(dy);
                                    let _ = conn.send_motion_datagram(&MotionDatagram {
                                        version: ProtocolVersion::current(),
                                        seq: motion_seq,
                                        acc_x,
                                        acc_y,
                                        acc_scroll_x: acc_sx,
                                        acc_scroll_y: acc_sy,
                                    });
                                }
                            }
                            RawInputEvent::MouseMoveDelta { dx, dy } => {
                                if is_remote {
                                    motion_seq = motion_seq.wrapping_add(1);
                                    acc_x = acc_x.saturating_add(i64::from(dx));
                                    acc_y = acc_y.saturating_add(i64::from(dy));
                                    let _ = conn.send_motion_datagram(&MotionDatagram {
                                        version: ProtocolVersion::current(),
                                        seq: motion_seq,
                                        acc_x,
                                        acc_y,
                                        acc_scroll_x: acc_sx,
                                        acc_scroll_y: acc_sy,
                                    });
                                } else if let Some((_mon_id, cx, cy)) = native_cursor_position() {
                                    let local_h = (local_primary.phys_height as i32).max(1);
                                    let local_w = (local_primary.phys_width as i32).max(1);
                                    if cy > CORNER_DEAD_ZONE_PX && cy < local_h - CORNER_DEAD_ZONE_PX {
                                        // Determine arranged side (right by default, or left if user dragged Screen 2 left of Screen 1)
                                        let desk = state.desk_monitors();
                                        let local_x = desk.iter().find(|m| m.is_local).map_or(0, |m| m.desk_x_dip);
                                        let remote_x = desk.iter().find(|m| m.peer_id_hex == peer_id_hex).map_or(local_x + 1, |m| m.desk_x_dip);
                                        let remote_on_left = remote_x < local_x;

                                        let crossed_right = !remote_on_left && cx >= local_w - 2 && dx > 0;
                                        let crossed_left = remote_on_left && cx <= 1 && dx < 0;
                                        if crossed_right || crossed_left {
                                            is_remote = true;
                                            entry_seq = entry_seq.saturating_add(1);
                                            let _ = capture.set_suppression(true);
                                            let target_y = ((cy as i64) * (remote_primary.phys_height as i64) / (local_h as i64)) as i32;
                                            let target_x = if crossed_right {
                                                4
                                            } else {
                                                (remote_primary.phys_width as i32).saturating_sub(6).max(4)
                                            };
                                            // Reset motion baseline on entry
                                            motion_seq = motion_seq.wrapping_add(1);
                                            let _ = conn.send_fast_control(FastControlMsg::EnterScreen {
                                                entry_seq,
                                                monitor_id: remote_primary.id,
                                                abs_x_px: target_x,
                                                abs_y_px: target_y,
                                                held_modifiers: 0,
                                            }).await;
                                            let _ = conn.send_motion_datagram(&MotionDatagram {
                                                version: ProtocolVersion::current(),
                                                seq: motion_seq,
                                                acc_x,
                                                acc_y,
                                                acc_scroll_x: acc_sx,
                                                acc_scroll_y: acc_sy,
                                            });
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
                incoming = conn.recv_control() => {
                    match incoming {
                        Ok(ControlFrame::EdgeHit { edge, norm_pos_q16, .. }) => {
                            if is_remote {
                                is_remote = false;
                                let _ = capture.set_suppression(false);
                                let local_w = (local_primary.phys_width as i32).max(1);
                                let local_h = (local_primary.phys_height as i32).max(1);
                                let return_y = ((u64::from(norm_pos_q16) * (local_h as u64)) / 65535) as i32;
                                let return_x = match edge {
                                    ScreenEdge::Left => local_w.saturating_sub(8),
                                    ScreenEdge::Right => 8,
                                    _ => local_w / 2,
                                };
                                let _ = capture.warp_local_cursor(local_primary.id, return_x, return_y.clamp(16, local_h - 16));
                            }
                        }
                        Ok(ControlFrame::ReleaseAll) => {
                            is_remote = false;
                            let _ = capture.set_suppression(false);
                        }
                        Ok(_) => {}
                        Err(_) => {
                            // Link dropped — fail-safe return local!
                            let _ = capture.set_suppression(false);
                            break;
                        }
                    }
                }
            }
        }

        let _ = capture.set_suppression(false);
        let _ = conn.send_fast_control(FastControlMsg::ReleaseAll).await;
        endpoint.close();
    });

    Ok((ret_name, ret_mons))
}
