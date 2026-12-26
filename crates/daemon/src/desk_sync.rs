//! Live desk-arrangement sync across the whole desk: one controller
//! (A) plus every client it drives (B, C, D, ...).
//!
//! Desk pages must show the same physical layout: if A arranges B on
//! its right and C on its left, B's Desk page shows A on its left.
//! The wire update carries every monitor of the connected desk in
//! the *sender's* desk frame; a client receiving fellow-client
//! placements it has no monitor geometry for skips those entries
//! (its own pair geometry with the controller still syncs), and the
//! controller relays an arrangement edit made on any client to the
//! other clients.
//! The receiver re-anchors by pure translation — its own first local
//! monitor keeps its current position and every other monitor moves
//! by the same offset — which preserves all relative geometry
//! exactly (left/right/above/below, multi-monitor order, seam
//! alignment). Reflection would be wrong: the desk is one physical
//! space viewed from the same side on both machines, so only the
//! arbitrary origin differs between the two frames. Equivalently, the
//! peer-relative offset flips sign: B at +1920 from A means A at
//! -1920 from B.
//!
//! Conflicts are last-writer-wins on [`DeskLayoutStamp`]. Applying a
//! remote update never originates a new update (no echo loop); the
//! one reply path is a receiver holding a *newer* layout answering a
//! stale update with its own, so the sender converges instead of the
//! two sides keeping different layouts after a simultaneous edit or
//! a connect where both sides send their initial layout.

use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};
use std::time::{SystemTime, UNIX_EPOCH};

use driftpad_protocol::{
    ControlFrame, DeskLayoutStamp as WireStamp, DeskMonitorPlacement, MAX_DESK_COORD_DIP,
    MAX_DESK_PLACEMENTS, MonitorId, PeerId,
};

/// How far ahead of this machine's clock a remote desk stamp may be
/// before it is refused as poisoned. Last-writer-wins on a wall-clock
/// stamp means one peer with a clock set years ahead (or a malicious
/// stamp at `u64::MAX`) would win every future comparison: local
/// edits could never propagate and desk sync would wedge forever.
/// A day absorbs real LAN clock skew; anything beyond it is ignored
/// (positions and stamp untouched) instead of applied.
const MAX_DESK_STAMP_FUTURE_SKEW_MS: u64 = 24 * 60 * 60 * 1000;

use crate::config::{DaemonPersistentConfig, DeskLayoutStamp, DeskMonitorEntry};

/// Outcome of applying one remote [`ControlFrame::DeskLayoutUpdate`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeskLayoutApplyOutcome {
    /// Newer layout applied and stamped; caller persists the config.
    Applied,
    /// Same stamp as already stored: a re-send, nothing to do.
    Duplicate,
    /// Sender's layout is older than ours. Caller should reply with
    /// our current layout (same stamp) so the sender converges.
    Stale,
    /// Update did not belong to this session pair or had no local
    /// anchor monitor to re-anchor against; nothing changed.
    Ignored(&'static str),
}

/// Parses a 32-char hex peer id (first 16 fingerprint bytes) to bytes.
#[must_use]
pub fn peer_id_hex_to_bytes(hex: &str) -> Option<[u8; 16]> {
    if hex.len() != 32 {
        return None;
    }
    let mut out = [0u8; 16];
    for (idx, byte) in out.iter_mut().enumerate() {
        *byte = u8::from_str_radix(hex.get(idx * 2..idx * 2 + 2)?, 16).ok()?;
    }
    Some(out)
}

/// Lowercase hex form of a wire peer id, matching config peer ids.
#[must_use]
pub fn peer_id_bytes_to_hex(bytes: &[u8; 16]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Effective stamp for comparison/sending: a never-arranged layout
/// gets the local peer as origin so two default layouts still have a
/// deterministic winner (the greater peer id's default) instead of
/// both sides keeping "peer on my right" forever.
fn effective_stamp(stamp: &DeskLayoutStamp, local_peer_id_hex: &str) -> DeskLayoutStamp {
    if stamp.origin_peer_id_hex.is_empty() {
        DeskLayoutStamp {
            origin_peer_id_hex: local_peer_id_hex.to_owned(),
            ..stamp.clone()
        }
    } else {
        stamp.clone()
    }
}

fn stamp_order(a: &DeskLayoutStamp, b: &DeskLayoutStamp) -> Ordering {
    (a.updated_at_unix_ms, &a.origin_peer_id_hex, a.seq).cmp(&(
        b.updated_at_unix_ms,
        &b.origin_peer_id_hex,
        b.seq,
    ))
}

/// Builds the wire update for one connected peer (pair form of
/// [`build_desk_layout_update_for_peers`]).
#[must_use]
pub fn build_desk_layout_update(
    desk_monitors: &[DeskMonitorEntry],
    stamp: &DeskLayoutStamp,
    local_peer_id_hex: &str,
    remote_peer_id_hex: &str,
) -> Option<ControlFrame> {
    build_desk_layout_update_for_peers(
        desk_monitors,
        stamp,
        local_peer_id_hex,
        &[remote_peer_id_hex.to_owned()],
    )
}

/// Builds the wire update for the connected desk from the local desk.
/// This machine's monitors plus every included (connected) peer's
/// monitors are carried, so a controller's arrangement of B, C and D
/// reaches each client whole. Entries for offline peers are neither
/// the receiver's business nor its to rearrange. Returns `None` when
/// a peer id is not valid hex or the desk has no included monitor.
#[must_use]
pub fn build_desk_layout_update_for_peers(
    desk_monitors: &[DeskMonitorEntry],
    stamp: &DeskLayoutStamp,
    local_peer_id_hex: &str,
    included_peer_id_hexes: &[String],
) -> Option<ControlFrame> {
    let local_id = PeerId(peer_id_hex_to_bytes(local_peer_id_hex)?);
    let effective = effective_stamp(stamp, local_peer_id_hex);
    let origin = PeerId(peer_id_hex_to_bytes(&effective.origin_peer_id_hex)?);
    // Dedupe by (owner, monitor) and cap at the wire limit: the desk
    // list can carry duplicates (a UI save with a re-keyed entry, a
    // peer Hello repeating a monitor id, a hand-edited config), and
    // the codec rejects duplicate/overflowing placements — which the
    // session supervisor would surface as a link failure and a
    // reconnect/approval loop instead of a skipped desk frame.
    let mut seen: BTreeSet<([u8; 16], u32)> = BTreeSet::new();
    let placements: Vec<DeskMonitorPlacement> = desk_monitors
        .iter()
        .filter_map(|m| {
            let owner = if m.is_local {
                local_id
            } else if included_peer_id_hexes.contains(&m.peer_id_hex) {
                PeerId(peer_id_hex_to_bytes(&m.peer_id_hex)?)
            } else {
                return None;
            };
            if !seen.insert((owner.0, m.monitor_id)) {
                return None;
            }
            Some(DeskMonitorPlacement {
                owner_peer_id: owner,
                monitor_id: MonitorId(m.monitor_id),
                desk_x_dip: m.desk_x_dip.clamp(-MAX_DESK_COORD_DIP, MAX_DESK_COORD_DIP),
                desk_y_dip: m.desk_y_dip.clamp(-MAX_DESK_COORD_DIP, MAX_DESK_COORD_DIP),
            })
        })
        .take(MAX_DESK_PLACEMENTS)
        .collect();
    if placements.is_empty() {
        return None;
    }
    Some(ControlFrame::DeskLayoutUpdate {
        stamp: WireStamp {
            updated_at_unix_ms: effective.updated_at_unix_ms,
            origin_peer_id: origin,
            seq: effective.seq,
        },
        placements,
    })
}

/// Applies a remote desk layout to `config` (positions + stamp only;
/// which monitors exist stays backend-owned, so placements for
/// monitors this machine does not know are skipped, never created).
/// The caller persists the config when the outcome is
/// [`DeskLayoutApplyOutcome::Applied`].
pub fn apply_desk_layout_update(
    config: &mut DaemonPersistentConfig,
    sender_peer_id_hex: &str,
    local_peer_id_hex: &str,
    stamp: WireStamp,
    placements: &[DeskMonitorPlacement],
) -> DeskLayoutApplyOutcome {
    let Some(sender_bytes) = peer_id_hex_to_bytes(sender_peer_id_hex) else {
        return DeskLayoutApplyOutcome::Ignored("unknown sender peer id");
    };
    let Some(local_bytes) = peer_id_hex_to_bytes(local_peer_id_hex) else {
        return DeskLayoutApplyOutcome::Ignored("unknown local peer id");
    };
    // The stamp origin is whoever made the edit: the sender, us (a
    // layout we made, relayed back as the stale reply), or a fellow
    // client of the same controller whose edit the controller is
    // relaying — in that case the origin owns placements in the
    // update. An origin unrelated to the update is not trusted.
    let origin_known = stamp.origin_peer_id.0 == sender_bytes
        || stamp.origin_peer_id.0 == local_bytes
        || placements
            .iter()
            .any(|p| p.owner_peer_id == stamp.origin_peer_id);
    if !origin_known {
        return DeskLayoutApplyOutcome::Ignored("stamp origin is not in this session");
    }
    // Fellow-client placements are expected (the controller sends the
    // whole desk); entries we have no geometry for are skipped below.
    // But an update with nothing for the sender or us is not ours.
    if !placements
        .iter()
        .any(|p| p.owner_peer_id.0 == sender_bytes || p.owner_peer_id.0 == local_bytes)
    {
        return DeskLayoutApplyOutcome::Ignored("placement owner is not in this session");
    }

    // Refuse far-future stamps before they can poison the persisted
    // last-writer-wins clock (see MAX_DESK_STAMP_FUTURE_SKEW_MS).
    let now_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64);
    if stamp.updated_at_unix_ms > now_ms.saturating_add(MAX_DESK_STAMP_FUTURE_SKEW_MS) {
        return DeskLayoutApplyOutcome::Ignored("stamp too far in future");
    }

    let received = DeskLayoutStamp {
        updated_at_unix_ms: stamp.updated_at_unix_ms,
        origin_peer_id_hex: peer_id_bytes_to_hex(&stamp.origin_peer_id.0),
        seq: stamp.seq,
    };
    let current = effective_stamp(&config.desk_layout_stamp, local_peer_id_hex);
    match stamp_order(&received, &current) {
        Ordering::Less => return DeskLayoutApplyOutcome::Stale,
        Ordering::Equal => return DeskLayoutApplyOutcome::Duplicate,
        Ordering::Greater => {}
    }

    // Re-anchor: our first local monitor present in the update keeps
    // its current position; everything else translates by the same
    // offset. Without a local anchor the sender's frame cannot be
    // related to ours, so the update is unusable.
    let anchor = config
        .desk_monitors
        .iter()
        .filter(|m| m.is_local)
        .find_map(|m| {
            placements
                .iter()
                .find(|p| p.owner_peer_id.0 == local_bytes && p.monitor_id.0 == m.monitor_id)
                .map(|p| {
                    (
                        m.desk_x_dip.saturating_sub(p.desk_x_dip),
                        m.desk_y_dip.saturating_sub(p.desk_y_dip),
                    )
                })
        });
    let Some((dx, dy)) = anchor else {
        return DeskLayoutApplyOutcome::Ignored("no local monitor anchor in update");
    };

    for entry in &mut config.desk_monitors {
        // Local, sender, and any fellow client we already know
        // geometry for; unknown owners have no entry and are skipped.
        let owner_bytes = if entry.is_local {
            local_bytes
        } else if let Some(bytes) = peer_id_hex_to_bytes(&entry.peer_id_hex) {
            bytes
        } else {
            continue;
        };
        if let Some(p) = placements
            .iter()
            .find(|p| p.owner_peer_id.0 == owner_bytes && p.monitor_id.0 == entry.monitor_id)
        {
            entry.desk_x_dip = p
                .desk_x_dip
                .saturating_add(dx)
                .clamp(-2 * MAX_DESK_COORD_DIP, 2 * MAX_DESK_COORD_DIP);
            entry.desk_y_dip = p
                .desk_y_dip
                .saturating_add(dy)
                .clamp(-2 * MAX_DESK_COORD_DIP, 2 * MAX_DESK_COORD_DIP);
        }
    }
    config.desk_layout_stamp = received;
    DeskLayoutApplyOutcome::Applied
}

/// Whether any monitor present in both lists moved. Existence changes
/// (peer registered on connect, display hotplugged) are not user
/// arrangement edits and must not bump the sync stamp, or a reconnect
/// default could overwrite the peer's arranged layout.
#[must_use]
pub fn desk_positions_moved(before: &[DeskMonitorEntry], after: &[DeskMonitorEntry]) -> bool {
    let before_pos: BTreeMap<&str, (i32, i32)> = before
        .iter()
        .map(|m| (m.key.as_str(), (m.desk_x_dip, m.desk_y_dip)))
        .collect();
    after.iter().any(|m| {
        before_pos
            .get(m.key.as_str())
            .is_some_and(|&pos| pos != (m.desk_x_dip, m.desk_y_dip))
    })
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::{
        DeskLayoutApplyOutcome, apply_desk_layout_update, build_desk_layout_update,
        build_desk_layout_update_for_peers, desk_positions_moved, peer_id_hex_to_bytes,
    };
    use crate::config::{AppSettings, DaemonPersistentConfig, DeskLayoutStamp, DeskMonitorEntry};
    use driftpad_protocol::{ControlFrame, DeskLayoutStamp as WireStamp, MonitorId, PeerId};

    // Peer ids chosen so B > A for the default-layout tie-break.
    const A: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    const B: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

    fn entry(peer: &str, monitor_id: u32, x: i32, y: i32) -> DeskMonitorEntry {
        DeskMonitorEntry {
            key: format!(
                "{}:{monitor_id}",
                if peer == "local" { "local" } else { peer }
            ),
            peer_id_hex: peer.to_owned(),
            machine_name: peer.to_owned(),
            monitor_id,
            phys_width: 1920,
            phys_height: 1080,
            scale_percent: 100,
            desk_x_dip: x,
            desk_y_dip: y,
            is_local: peer == "local",
            online: true,
        }
    }

    fn config(desk: Vec<DeskMonitorEntry>, stamp: DeskLayoutStamp) -> DaemonPersistentConfig {
        DaemonPersistentConfig {
            config_schema: 3,
            role: "server".to_owned(),
            machine_name: "test".to_owned(),
            desk_monitors: desk,
            desk_layout_stamp: stamp,
            settings: AppSettings::default(),
        }
    }

    fn stamp(ts: u64, origin: &str, seq: u64) -> DeskLayoutStamp {
        DeskLayoutStamp {
            updated_at_unix_ms: ts,
            origin_peer_id_hex: origin.to_owned(),
            seq,
        }
    }

    fn pos(cfg: &DaemonPersistentConfig, peer: &str, monitor_id: u32) -> (i32, i32) {
        let m = cfg
            .desk_monitors
            .iter()
            .find(|m| m.peer_id_hex == peer && m.monitor_id == monitor_id)
            .unwrap();
        (m.desk_x_dip, m.desk_y_dip)
    }

    /// Builds an update as `sender` (local frame: own monitors are
    /// "local" entries, the other peer is keyed by hex) and applies it
    /// to `receiver_cfg` as the other side.
    fn sync(
        sender_desk: Vec<DeskMonitorEntry>,
        sender_stamp: DeskLayoutStamp,
        sender_hex: &str,
        receiver_cfg: &mut DaemonPersistentConfig,
        receiver_hex: &str,
    ) -> DeskLayoutApplyOutcome {
        let frame = build_desk_layout_update(&sender_desk, &sender_stamp, sender_hex, receiver_hex)
            .unwrap();
        let ControlFrame::DeskLayoutUpdate { stamp, placements } = frame else {
            panic!("expected desk layout update");
        };
        apply_desk_layout_update(receiver_cfg, sender_hex, receiver_hex, stamp, &placements)
    }

    #[test]
    fn peer_on_right_of_a_shows_a_on_left_of_b() {
        // A arranged: A at origin, B on the right.
        let a_desk = vec![entry("local", 1, 0, 0), entry(B, 1, 1920, 0)];
        // B before sync: itself at origin, A defaulted to its right
        // (the contradictory pre-sync state).
        let mut b_cfg = config(
            vec![entry("local", 1, 0, 0), entry(A, 1, 1920, 0)],
            DeskLayoutStamp::default(),
        );
        let outcome = sync(a_desk, stamp(100, A, 1), A, &mut b_cfg, B);
        assert_eq!(outcome, DeskLayoutApplyOutcome::Applied);
        assert_eq!(pos(&b_cfg, "local", 1), (0, 0), "B stays anchored");
        assert_eq!(pos(&b_cfg, A, 1), (-1920, 0), "A is on B's left");
        assert_eq!(b_cfg.desk_layout_stamp, stamp(100, A, 1));
    }

    #[test]
    fn peer_below_and_multi_monitor_order_preserved() {
        // A has two monitors; B arranged below A's second monitor.
        let a_desk = vec![
            entry("local", 1, 0, 0),
            entry("local", 2, 1920, 0),
            entry(B, 1, 1920, 1080),
            entry(B, 2, 3840, 1080),
        ];
        let mut b_cfg = config(
            vec![
                entry("local", 1, 0, 0),
                entry("local", 2, 1920, 0),
                entry(A, 1, 0, -1080),
                entry(A, 2, 1920, -1080),
            ],
            DeskLayoutStamp::default(),
        );
        // B's own second monitor is offset in B's frame; anchor is
        // B's first local monitor, so relative geometry must survive.
        let outcome = sync(a_desk, stamp(50, A, 1), A, &mut b_cfg, B);
        assert_eq!(outcome, DeskLayoutApplyOutcome::Applied);
        assert_eq!(pos(&b_cfg, "local", 1), (0, 0));
        assert_eq!(pos(&b_cfg, "local", 2), (1920, 0));
        assert_eq!(pos(&b_cfg, A, 1), (-1920, -1080), "A1 above-left of B");
        assert_eq!(pos(&b_cfg, A, 2), (0, -1080), "A2 directly above B1");
    }

    #[test]
    fn round_trip_back_to_sender_is_identity() {
        // A -> B -> A must reproduce A's original frame exactly (no
        // drift from repeated re-anchoring).
        let a_desk = vec![entry("local", 1, 300, -200), entry(B, 1, -1620, 400)];
        let mut b_cfg = config(
            vec![entry("local", 1, 0, 0), entry(A, 1, 1920, 0)],
            DeskLayoutStamp::default(),
        );
        assert_eq!(
            sync(a_desk.clone(), stamp(10, A, 1), A, &mut b_cfg, B),
            DeskLayoutApplyOutcome::Applied
        );
        // B now edits (stamp bumped past A's) and sends back; A
        // re-anchors on its own monitor and sees B where B put it
        // relative to A: B local (0,0), A at (-1920+... ) in B frame.
        let b_desk = b_cfg.desk_monitors.clone();
        let mut a_cfg = config(a_desk, stamp(10, A, 1));
        assert_eq!(
            sync(b_desk, stamp(11, B, 1), B, &mut a_cfg, A),
            DeskLayoutApplyOutcome::Applied
        );
        assert_eq!(pos(&a_cfg, "local", 1), (300, -200), "A anchored");
        // In B's frame A was at (-1920-300+300, ...) — assert the
        // relative offset A->B matches B's frame B->A negated.
        let (ax, ay) = pos(&a_cfg, "local", 1);
        let (bx, by) = pos(&a_cfg, B, 1);
        let (b_local_x, b_local_y) = pos(&b_cfg, "local", 1);
        let (b_a_x, b_a_y) = pos(&b_cfg, A, 1);
        assert_eq!((bx - ax, by - ay), (b_local_x - b_a_x, b_local_y - b_a_y));
    }

    #[test]
    fn last_writer_wins_stale_duplicate_and_default_tiebreak() {
        let a_desk = vec![entry("local", 1, 0, 0), entry(B, 1, -1920, 0)];
        let mut b_cfg = config(
            vec![entry("local", 1, 0, 0), entry(A, 1, 1920, 0)],
            stamp(200, B, 3),
        );
        // Older edit from A loses; B replies with its own (caller).
        assert_eq!(
            sync(a_desk.clone(), stamp(100, A, 1), A, &mut b_cfg, B),
            DeskLayoutApplyOutcome::Stale
        );
        assert_eq!(pos(&b_cfg, A, 1), (1920, 0), "unchanged");
        // Same stamp again is a duplicate, not an echo trigger.
        assert_eq!(
            sync(a_desk.clone(), stamp(200, B, 3), A, &mut b_cfg, B),
            DeskLayoutApplyOutcome::Duplicate
        );
        // Both never-arranged: greater peer id (B) wins the tie, so
        // A's default is stale at B and B's default applies at A.
        let mut b_default = config(
            vec![entry("local", 1, 0, 0), entry(A, 1, 1920, 0)],
            DeskLayoutStamp::default(),
        );
        assert_eq!(
            sync(a_desk, DeskLayoutStamp::default(), A, &mut b_default, B),
            DeskLayoutApplyOutcome::Stale
        );
        let b_desk = vec![entry("local", 1, 0, 0), entry(A, 1, 1920, 0)];
        let mut a_default = config(
            vec![entry("local", 1, 0, 0), entry(B, 1, 1920, 0)],
            DeskLayoutStamp::default(),
        );
        assert_eq!(
            sync(b_desk, DeskLayoutStamp::default(), B, &mut a_default, A),
            DeskLayoutApplyOutcome::Applied
        );
        assert_eq!(
            pos(&a_default, B, 1),
            (-1920, 0),
            "B default wins: A right of B, so B sits left of A"
        );
    }

    #[test]
    fn third_party_owners_and_origins_are_ignored() {
        let mut b_cfg = config(
            vec![entry("local", 1, 0, 0), entry(A, 1, 1920, 0)],
            DeskLayoutStamp::default(),
        );
        let third = PeerId(peer_id_hex_to_bytes("cccccccccccccccccccccccccccccccc").unwrap());
        let placements = vec![driftpad_protocol::DeskMonitorPlacement {
            owner_peer_id: third,
            monitor_id: MonitorId(1),
            desk_x_dip: 0,
            desk_y_dip: 0,
        }];
        let outcome = apply_desk_layout_update(
            &mut b_cfg,
            A,
            B,
            WireStamp {
                updated_at_unix_ms: 999,
                origin_peer_id: PeerId(peer_id_hex_to_bytes(A).unwrap()),
                seq: 1,
            },
            &placements,
        );
        assert!(matches!(outcome, DeskLayoutApplyOutcome::Ignored(_)));
        assert_eq!(pos(&b_cfg, A, 1), (1920, 0));
    }

    #[test]
    fn build_filters_offline_third_peers() {
        let desk = vec![
            entry("local", 1, 0, 0),
            entry(B, 1, 1920, 0),
            entry("cccccccccccccccccccccccccccccccc", 1, 3840, 0),
        ];
        let frame = build_desk_layout_update(&desk, &stamp(1, A, 1), A, B).unwrap();
        let ControlFrame::DeskLayoutUpdate { placements, .. } = frame else {
            panic!("expected desk layout update");
        };
        assert_eq!(placements.len(), 2, "third peer not shared");
    }

    #[test]
    fn controller_desk_with_two_clients_syncs_whole_and_relays_edits() {
        const C: &str = "cccccccccccccccccccccccccccccccc";
        // A controls B (right) and C (left).
        let a_desk = vec![
            entry("local", 1, 0, 0),
            entry(B, 1, 1920, 0),
            entry(C, 1, -1920, 0),
        ];
        let frame = build_desk_layout_update_for_peers(
            &a_desk,
            &stamp(100, A, 1),
            A,
            &[B.to_owned(), C.to_owned()],
        )
        .unwrap();
        let ControlFrame::DeskLayoutUpdate {
            stamp: wire,
            placements,
        } = frame
        else {
            panic!("expected desk layout update");
        };
        assert_eq!(placements.len(), 3, "whole desk carried");
        // B knows only itself + A: C's placement is skipped, pair
        // geometry still applies (A on B's left).
        let mut b_cfg = config(
            vec![entry("local", 1, 0, 0), entry(A, 1, 1920, 0)],
            DeskLayoutStamp::default(),
        );
        assert_eq!(
            apply_desk_layout_update(&mut b_cfg, A, B, wire, &placements),
            DeskLayoutApplyOutcome::Applied
        );
        assert_eq!(pos(&b_cfg, A, 1), (-1920, 0));

        // C rearranges on its own desk; A applies and relays to B with
        // origin=C. B must accept the relayed stamp (origin owns
        // placements) instead of ignoring it as a third party.
        let relayed = build_desk_layout_update_for_peers(
            &[
                entry("local", 1, 0, 0),
                entry(B, 1, 1920, 1080),
                entry(C, 1, -1920, 0),
            ],
            &stamp(200, C, 1),
            A,
            &[B.to_owned(), C.to_owned()],
        )
        .unwrap();
        let ControlFrame::DeskLayoutUpdate {
            stamp: wire,
            placements,
        } = relayed
        else {
            panic!("expected desk layout update");
        };
        assert_eq!(
            apply_desk_layout_update(&mut b_cfg, A, B, wire, &placements),
            DeskLayoutApplyOutcome::Applied,
            "relayed fellow-client edit applies"
        );
        // B anchored at origin; A moved up relative to B.
        assert_eq!(pos(&b_cfg, "local", 1), (0, 0));
        assert_eq!(pos(&b_cfg, A, 1), (-1920, -1080));
    }

    #[test]
    fn moved_detection_ignores_existence_changes() {
        let before = vec![entry("local", 1, 0, 0)];
        let registered = vec![entry("local", 1, 0, 0), entry(B, 1, 1920, 0)];
        assert!(!desk_positions_moved(&before, &registered));
        let dragged = vec![entry("local", 1, 0, 0), entry(B, 1, -1920, 0)];
        assert!(desk_positions_moved(&registered, &dragged));
    }

    #[test]
    fn far_future_stamp_cannot_poison_desk_sync() {
        // A peer with a clock years ahead (or a malicious u64::MAX
        // stamp) must not win last-writer-wins forever: the update is
        // ignored whole, so local edits keep propagating afterwards.
        let a_desk = vec![entry("local", 1, 0, 0), entry(B, 1, -1920, 0)];
        let mut b_cfg = config(
            vec![entry("local", 1, 0, 0), entry(A, 1, 1920, 0)],
            DeskLayoutStamp::default(),
        );
        let outcome = sync(a_desk, stamp(u64::MAX, A, u64::MAX), A, &mut b_cfg, B);
        assert!(matches!(outcome, DeskLayoutApplyOutcome::Ignored(_)));
        assert_eq!(pos(&b_cfg, A, 1), (1920, 0), "positions untouched");
        assert_eq!(
            b_cfg.desk_layout_stamp,
            DeskLayoutStamp::default(),
            "poisoned stamp not persisted"
        );
    }

    #[test]
    fn build_dedupes_duplicate_desk_entries() {
        // Duplicate (owner, monitor) entries — re-keyed UI save, a
        // Hello repeating a monitor id — must not reach the wire,
        // where the codec would reject the whole frame.
        let desk = vec![
            entry("local", 1, 0, 0),
            entry(B, 1, 1920, 0),
            entry(B, 1, -1920, 0),
            entry("local", 1, 500, 500),
        ];
        let frame = build_desk_layout_update(&desk, &stamp(1, A, 1), A, B).unwrap();
        let ControlFrame::DeskLayoutUpdate { placements, .. } = frame else {
            panic!("expected desk layout update");
        };
        assert_eq!(placements.len(), 2, "one placement per monitor");
        assert_eq!(placements[1].desk_x_dip, 1920, "first entry wins");
    }

    #[test]
    fn local_edit_stamp_beats_applied_peer_stamp_despite_clock_skew() {
        // Peer clock is far ahead; our wall clock says 100 but the
        // edit must still win over the applied stamp at 999_999.
        let applied = stamp(999_999, B, 7);
        let next = applied.next_local(A, 100);
        assert_eq!(next.updated_at_unix_ms, 1_000_000);
        assert_eq!(next.origin_peer_id_hex, A);
        assert_eq!(next.seq, 1);
        let again = next.next_local(A, 100);
        assert_eq!(again.updated_at_unix_ms, 1_000_001);
        assert_eq!(again.seq, 2);
    }
}
