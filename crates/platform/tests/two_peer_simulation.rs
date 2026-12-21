//! End-to-end two-peer in-process simulation tests communicating over encoded wire bytes.
#![allow(clippy::unwrap_used)]

use std::collections::VecDeque;

use driftpad_core::{
    ActionBatch, DEFAULT_SILENCE_TIMEOUT_MS, DeviceRole, EngineAction, HID_ESCAPE, HID_LEFT_ALT,
    HID_LEFT_CTRL, HID_LEFT_SHIFT, PeerSessionEngine, PlacedMonitor, SwitchState, VirtualDesk,
};
use driftpad_platform::{FakePlatform, InputCaptureBackend, InputInjectionBackend, RawInputEvent};
use driftpad_protocol::{
    ControlStreamDecoder, FAST_CONTROL_BUF_LEN, HidUsage, MonitorId, MonitorSpec, MotionDatagram,
    PeerId, encode_fast_msg,
};
use proptest::prelude::*;

const SERVER_ID: PeerId = PeerId([0xAA; 16]);
const CLIENT_ID: PeerId = PeerId([0xBB; 16]);
const SERVER_MON: MonitorId = MonitorId(1);
const CLIENT_MON: MonitorId = MonitorId(10);

struct TwoPeerRig {
    server: PeerSessionEngine,
    server_plat: FakePlatform,
    client: PeerSessionEngine,
    client_plat: FakePlatform,
    server_rx_stream: ControlStreamDecoder,
    client_rx_stream: ControlStreamDecoder,
    s2c_control: VecDeque<Vec<u8>>,
    c2s_control: VecDeque<Vec<u8>>,
    s2c_datagrams: VecDeque<[u8; 32]>,
    link_up: bool,
    now_ms: u64,
}

impl TwoPeerRig {
    fn new() -> Self {
        let server_spec = MonitorSpec {
            id: SERVER_MON,
            phys_x: 0,
            phys_y: 0,
            phys_width: 1920,
            phys_height: 1080,
            scale_percent: 100,
        };
        let client_spec = MonitorSpec {
            id: CLIENT_MON,
            phys_x: 0,
            phys_y: 0,
            phys_width: 3840,
            phys_height: 2160,
            scale_percent: 200,
        };

        let mut server_desk = VirtualDesk::new();
        server_desk
            .upsert_monitor(PlacedMonitor {
                peer_id: SERVER_ID,
                spec: server_spec,
                desk_x_dip: 0,
                desk_y_dip: 0,
            })
            .unwrap();
        server_desk
            .upsert_monitor(PlacedMonitor {
                peer_id: CLIENT_ID,
                spec: client_spec,
                desk_x_dip: 1920,
                desk_y_dip: 0,
            })
            .unwrap();

        let mut client_desk = VirtualDesk::new();
        client_desk
            .upsert_monitor(PlacedMonitor {
                peer_id: CLIENT_ID,
                spec: client_spec,
                desk_x_dip: 0,
                desk_y_dip: 0,
            })
            .unwrap();

        let server = PeerSessionEngine::new(
            SERVER_ID,
            DeviceRole::Server,
            server_desk,
            SERVER_MON,
            960,
            540,
        );
        let client = PeerSessionEngine::new(
            CLIENT_ID,
            DeviceRole::Client,
            client_desk,
            CLIENT_MON,
            100,
            100,
        );

        Self {
            server,
            server_plat: FakePlatform::new(vec![server_spec]),
            client,
            client_plat: FakePlatform::new(vec![client_spec]),
            server_rx_stream: ControlStreamDecoder::new(),
            client_rx_stream: ControlStreamDecoder::new(),
            s2c_control: VecDeque::new(),
            c2s_control: VecDeque::new(),
            s2c_datagrams: VecDeque::new(),
            link_up: true,
            now_ms: 0,
        }
    }

    fn apply_server_actions(&mut self, batch: &ActionBatch) {
        let mut stack = [0u8; FAST_CONTROL_BUF_LEN];
        for action in batch.iter() {
            match action {
                EngineAction::SetLocalSuppression(s) => {
                    self.server_plat.set_suppression(s).unwrap();
                }
                EngineAction::WarpLocalCursor {
                    monitor_id,
                    x_px,
                    y_px,
                } => {
                    self.server_plat
                        .warp_local_cursor(monitor_id, x_px, y_px)
                        .unwrap();
                }
                EngineAction::SendDatagram { datagram, .. } if self.link_up => {
                    self.s2c_datagrams.push_back(datagram.encode());
                }
                EngineAction::SendControl { frame, .. } if self.link_up => {
                    let len = encode_fast_msg(frame, &mut stack).unwrap();
                    self.s2c_control.push_back(stack[..len].to_vec());
                }
                _ => {}
            }
        }
    }

    fn apply_client_actions(&mut self, batch: &ActionBatch) {
        let mut stack = [0u8; FAST_CONTROL_BUF_LEN];
        for action in batch.iter() {
            match action {
                EngineAction::InjectMoveDelta { dx, dy } => {
                    self.client_plat.move_cursor_delta(dx, dy).unwrap();
                }
                EngineAction::InjectWarpCursor {
                    monitor_id,
                    x_px,
                    y_px,
                } => {
                    self.client_plat
                        .warp_cursor(monitor_id, x_px, y_px)
                        .unwrap();
                }
                EngineAction::InjectScroll { dx, dy } => {
                    self.client_plat.inject_scroll(dx, dy).unwrap();
                }
                EngineAction::InjectMouseButton { button, pressed } => {
                    self.client_plat.inject_button(button, pressed).unwrap();
                }
                EngineAction::InjectKey { usage, pressed } => {
                    self.client_plat.inject_key(usage, pressed).unwrap();
                }
                EngineAction::ReleaseAllLocalInjected => {
                    self.client_plat.release_all().unwrap();
                }
                EngineAction::SendControl { frame, .. } if self.link_up => {
                    let len = encode_fast_msg(frame, &mut stack).unwrap();
                    self.c2s_control.push_back(stack[..len].to_vec());
                }
                _ => {}
            }
        }
    }

    fn feed_server_event(&mut self, event: RawInputEvent) {
        let mut batch = ActionBatch::new();
        match event {
            RawInputEvent::MouseMoveDelta { dx, dy } => {
                self.server
                    .on_local_mouse_delta(dx, dy, self.now_ms, &mut batch);
            }
            RawInputEvent::MouseWheel { dx, dy } => {
                self.server.on_local_scroll(dx, dy, self.now_ms, &mut batch);
            }
            RawInputEvent::MouseButton { button, pressed } => {
                self.server
                    .on_local_mouse_button(button, pressed, self.now_ms, &mut batch);
            }
            RawInputEvent::Key { usage, pressed } => {
                self.server
                    .on_local_key(usage, pressed, self.now_ms, &mut batch);
            }
            RawInputEvent::SessionDeactivated => {
                self.server
                    .on_local_session_deactivated(self.now_ms, &mut batch);
            }
        }
        self.apply_server_actions(&batch);
    }

    fn pump_network(&mut self) {
        while !self.s2c_control.is_empty()
            || !self.c2s_control.is_empty()
            || !self.s2c_datagrams.is_empty()
        {
            while let Some(bytes) = self.s2c_control.pop_front() {
                let mut frames = Vec::new();
                self.client_rx_stream
                    .feed(&bytes, |f| frames.push(f))
                    .unwrap();
                for frame in frames {
                    let mut batch = ActionBatch::new();
                    self.client
                        .on_remote_control(SERVER_ID, &frame, self.now_ms, &mut batch);
                    self.apply_client_actions(&batch);
                }
            }
            while let Some(raw) = self.s2c_datagrams.pop_front() {
                let dg = MotionDatagram::decode(&raw).unwrap();
                let mut batch = ActionBatch::new();
                self.client
                    .on_remote_datagram(SERVER_ID, dg, self.now_ms, &mut batch);
                self.apply_client_actions(&batch);
            }
            while let Some(bytes) = self.c2s_control.pop_front() {
                let mut frames = Vec::new();
                self.server_rx_stream
                    .feed(&bytes, |f| frames.push(f))
                    .unwrap();
                for frame in frames {
                    let mut batch = ActionBatch::new();
                    self.server
                        .on_remote_control(CLIENT_ID, &frame, self.now_ms, &mut batch);
                    self.apply_server_actions(&batch);
                }
            }
        }
    }

    fn tick(&mut self, delta_ms: u64) {
        self.now_ms = self.now_ms.saturating_add(delta_ms);
        let mut s_batch = ActionBatch::new();
        self.server.on_tick(self.now_ms, &mut s_batch);
        self.apply_server_actions(&s_batch);

        let mut c_batch = ActionBatch::new();
        self.client.on_tick(self.now_ms, &mut c_batch);
        self.apply_client_actions(&c_batch);
    }
}

#[test]
fn switches_across_mixed_dpi_and_returns_cleanly() {
    let mut rig = TwoPeerRig::new();
    assert_eq!(rig.server.state(), SwitchState::Local);

    // Move right past 1920px edge at y = 540 (midpoint)
    rig.feed_server_event(RawInputEvent::MouseMoveDelta { dx: 1000, dy: 0 });
    assert_eq!(rig.server.state(), SwitchState::Entering);
    assert!(rig.server_plat.is_suppressing());

    rig.pump_network();
    assert_eq!(rig.server.state(), SwitchState::Remote);
    assert_eq!(rig.client.state(), SwitchState::Remote);
    let (cmon, cx, cy) = rig.client_plat.cursor_position();
    assert_eq!(cmon, CLIENT_MON);
    assert_eq!(cx, 1);
    assert!((cy - 1080).abs() <= 2);

    // Move right onto client and type a key + scroll
    rig.feed_server_event(RawInputEvent::MouseMoveDelta { dx: 500, dy: 0 });
    rig.feed_server_event(RawInputEvent::Key {
        usage: HidUsage(0x04),
        pressed: true,
    });
    rig.feed_server_event(RawInputEvent::Key {
        usage: HidUsage(0x04),
        pressed: false,
    });
    rig.feed_server_event(RawInputEvent::MouseWheel { dx: 0, dy: 120 });
    rig.pump_network();
    assert_eq!(rig.client_plat.cursor_position().1, 501);
    assert_eq!(rig.client_plat.scroll_total(), (0, 120));

    // Move left back across seam -> returns to Server Local at proportional y ~ 540
    rig.feed_server_event(RawInputEvent::MouseMoveDelta { dx: -600, dy: 0 });
    rig.pump_network();
    assert_eq!(rig.server.state(), SwitchState::Local);
    assert_eq!(rig.client.state(), SwitchState::Local);
    assert!(!rig.server_plat.is_suppressing());
    let (smon, sx, sy) = rig.server_plat.cursor_position();
    assert_eq!(smon, SERVER_MON);
    assert_eq!(sx, 1918);
    assert!((sy - 540).abs() <= 2);
}

#[test]
fn disconnect_mid_drag_releases_all_keys_and_buttons_and_restores_local() {
    let mut rig = TwoPeerRig::new();
    rig.feed_server_event(RawInputEvent::MouseMoveDelta { dx: 1000, dy: 0 });
    rig.pump_network();
    assert_eq!(rig.server.state(), SwitchState::Remote);

    // Start a Ctrl + Shift + Left-Click drag on the remote client
    rig.feed_server_event(RawInputEvent::Key {
        usage: HID_LEFT_CTRL,
        pressed: true,
    });
    rig.feed_server_event(RawInputEvent::Key {
        usage: HID_LEFT_SHIFT,
        pressed: true,
    });
    rig.feed_server_event(RawInputEvent::MouseButton {
        button: 0,
        pressed: true,
    });
    rig.feed_server_event(RawInputEvent::MouseMoveDelta { dx: 200, dy: 50 });
    rig.pump_network();
    assert!(!rig.client_plat.injected_held().is_empty());

    // Abruptly sever network mid-drag (no disconnect packet delivered!)
    rig.link_up = false;

    // Advance virtual clock to the 1,000 ms silence fail-safe timeout
    rig.tick(DEFAULT_SILENCE_TIMEOUT_MS);

    assert_eq!(rig.server.state(), SwitchState::Local);
    assert!(!rig.server_plat.is_suppressing());
    assert_eq!(rig.client.state(), SwitchState::Local);
    assert!(
        rig.client_plat.injected_held().is_empty(),
        "client must have zero stuck keys or mouse buttons after mid-drag disconnect"
    );
}

#[test]
fn recovers_exact_distance_across_dropped_and_reordered_datagrams() {
    let mut rig = TwoPeerRig::new();
    rig.feed_server_event(RawInputEvent::MouseMoveDelta { dx: 1000, dy: 0 });
    rig.pump_network();

    // Generate 5 motion datagrams (+100, +50, +75, +25, +150 = +400 total)
    for dx in [100, 50, 75, 25, 150] {
        rig.feed_server_event(RawInputEvent::MouseMoveDelta { dx, dy: 0 });
    }
    assert_eq!(rig.s2c_datagrams.len(), 5);

    // Drop packets 1 & 2, deliver packet 4 BEFORE packet 3 (reordered + 40% loss)
    let p0 = rig.s2c_datagrams.pop_front().unwrap();
    let _drop1 = rig.s2c_datagrams.pop_front().unwrap();
    let _drop2 = rig.s2c_datagrams.pop_front().unwrap();
    let p3 = rig.s2c_datagrams.pop_front().unwrap();
    let p4 = rig.s2c_datagrams.pop_front().unwrap();

    rig.s2c_datagrams.push_back(p0);
    rig.s2c_datagrams.push_back(p4); // newer arrives first
    rig.s2c_datagrams.push_back(p3); // stale arrives later, must be ignored
    rig.pump_network();

    // Entered at x = 1; +400 cumulative delta must land at exact x = 401
    assert_eq!(rig.client_plat.cursor_position().1, 401);
}

#[test]
fn panic_hotkey_restores_local_control_with_dead_network() {
    let mut rig = TwoPeerRig::new();
    rig.feed_server_event(RawInputEvent::MouseMoveDelta { dx: 1000, dy: 0 });
    rig.pump_network();
    assert_eq!(rig.server.state(), SwitchState::Remote);

    rig.link_up = false;
    for key in [HID_LEFT_CTRL, HID_LEFT_ALT, HID_LEFT_SHIFT, HID_ESCAPE] {
        rig.feed_server_event(RawInputEvent::Key {
            usage: key,
            pressed: true,
        });
    }

    assert_eq!(rig.server.state(), SwitchState::Local);
    assert!(!rig.server_plat.is_suppressing());
}

#[test]
fn corner_dead_zone_prevents_accidental_window_close_switch() {
    let mut rig = TwoPeerRig::new();
    // Move to top-right corner (y = 2 px, inside 8 DIP corner dead-zone)
    rig.feed_server_event(RawInputEvent::MouseMoveDelta { dx: 1000, dy: -538 });
    rig.pump_network();
    assert_eq!(rig.server.state(), SwitchState::Local);
    assert!(!rig.server_plat.is_suppressing());
}

#[derive(Debug, Clone)]
enum ChaosOp {
    Move(i32, i32),
    Key(u8, bool),
    Button(u8, bool),
    DropNextDatagram,
    Tick(u64),
}

fn arb_chaos_op() -> impl Strategy<Value = ChaosOp> {
    prop_oneof![
        (-400i32..=400i32, -300i32..=300i32).prop_map(|(dx, dy)| ChaosOp::Move(dx, dy)),
        (4u8..=40u8, any::<bool>()).prop_map(|(k, p)| ChaosOp::Key(k, p)),
        (0u8..4u8, any::<bool>()).prop_map(|(b, p)| ChaosOp::Button(b, p)),
        Just(ChaosOp::DropNextDatagram),
        (50u64..=300u64).prop_map(ChaosOp::Tick),
    ]
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(200))]

    #[test]
    fn proptest_chaos_never_leaves_stuck_keys_or_trapped_capture(
        ops in prop::collection::vec(arb_chaos_op(), 1..=60),
    ) {
        let mut rig = TwoPeerRig::new();
        // Start by pushing toward remote edge so many runs enter Remote
        rig.feed_server_event(RawInputEvent::MouseMoveDelta { dx: 1100, dy: 0 });
        rig.pump_network();

        for op in ops {
            match op {
                ChaosOp::Move(dx, dy) => rig.feed_server_event(RawInputEvent::MouseMoveDelta { dx, dy }),
                ChaosOp::Key(code, pressed) => rig.feed_server_event(RawInputEvent::Key {
                    usage: HidUsage(u16::from(code)),
                    pressed,
                }),
                ChaosOp::Button(button, pressed) => rig.feed_server_event(RawInputEvent::MouseButton {
                    button,
                    pressed,
                }),
                ChaosOp::DropNextDatagram => {
                    let _ = rig.s2c_datagrams.pop_front();
                }
                ChaosOp::Tick(dt) => rig.tick(dt),
            }
            rig.pump_network();
        }

        // Sudden link death at arbitrary point in schedule
        rig.link_up = false;
        rig.tick(DEFAULT_SILENCE_TIMEOUT_MS);

        prop_assert_eq!(rig.server.state(), SwitchState::Local);
        prop_assert!(!rig.server_plat.is_suppressing());
        prop_assert_eq!(rig.client.state(), SwitchState::Local);
        prop_assert!(rig.client_plat.injected_held().is_empty());
    }
}
