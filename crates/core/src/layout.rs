//! Pure desk-arrangement crossing resolution.
//!
//! The arranged position of every monitor on the virtual desk decides which
//! physical edge crossing leads where: a peer arranged on the left is entered
//! by pushing through the local left edge and left again through its right
//! edge, and likewise for right/top/bottom. This module is the single
//! implementation of that decision; the desktop session bridge only supplies
//! the arranged rectangles and acts on the result. Keeping it pure makes the
//! four-sided behaviour (including return crossings) unit-testable without
//! OS hooks or a live peer.

use driftpad_protocol::ScreenEdge;

/// Maximum gap (in desk DIPs) between two arranged monitors that still
/// counts as a shared seam. The desk UI snaps monitors flush, but DPI
/// rounding can leave a few DIPs of slack; 48 matches the tolerance the
/// session bridge historically used.
pub const MAX_SEAM_GAP_DIP: i32 = 48;

/// Inset (physical px) of the entry point from the target monitor's edge, so
/// the cursor lands inside the target instead of immediately re-triggering
/// an edge hit on the mating edge. 12 px (not a token 4) so returning
/// requires a deliberate push back through the seam, complementing the
/// time-based hysteresis in `switching::SwitchGate`.
pub const ENTRY_INSET_PX: i32 = 12;

/// One monitor rectangle as arranged on the virtual desk, in logical DIPs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DeskRect {
    /// Arranged left edge in desk DIPs.
    pub x_dip: i32,
    /// Arranged top edge in desk DIPs.
    pub y_dip: i32,
    /// Arranged width in DIPs (physical width converted at the DPI scale).
    pub width_dip: i32,
    /// Arranged height in DIPs.
    pub height_dip: i32,
    /// Physical width in pixels (entry-point conversion).
    pub phys_width: u32,
    /// Physical height in pixels (entry-point conversion).
    pub phys_height: u32,
}

/// A monitor that could receive a crossing from the source monitor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CrossingCandidate {
    /// Arranged rectangle of the candidate monitor.
    pub rect: DeskRect,
    /// `true` if the candidate belongs to the same computer as the source:
    /// the OS moves the cursor across that seam natively, so Driftpad must
    /// not treat it as a peer crossing.
    pub same_host: bool,
}

/// Result of resolving one edge push against the arranged desk.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CrossingResolution {
    /// No arranged monitor shares this edge segment: the edge is a wall.
    NoNeighbor,
    /// A same-computer monitor shares this edge segment; let the OS move
    /// the cursor natively and stay in the current routing state.
    SameHostNeighbor,
    /// Cross into `candidates[index]` at the given monitor-local physical
    /// entry point.
    Cross {
        /// Index into the candidates slice passed to [`resolve_crossing`].
        index: usize,
        /// Entry X in target-monitor physical pixels.
        entry_x_px: i32,
        /// Entry Y in target-monitor physical pixels.
        entry_y_px: i32,
    },
}

/// Resolves pushing through `edge` of `source` at normalized position
/// `norm_q16` (`0..=65535` along the edge) against the arranged candidates.
///
/// A candidate shares the seam only when both conditions hold:
///
/// 1. it is adjacent on that side within [`MAX_SEAM_GAP_DIP`], and
/// 2. the crossing point along the edge actually lies within the
///    candidate's perpendicular span — pushing through a part of the edge
///    that faces empty desk space is a wall, even if some monitor touches
///    another part of the same edge.
///
/// Among qualifying candidates the smallest seam gap wins; ties prefer a
/// same-host monitor (the OS seam) over a peer. The entry point preserves
/// the crossing position along the shared seam (converted through the
/// target's physical size) and is inset from the mating edge by
/// [`ENTRY_INSET_PX`], which is what makes the return crossing require a
/// deliberate push back through the opposite edge.
#[must_use]
pub fn resolve_crossing(
    source: DeskRect,
    edge: ScreenEdge,
    norm_q16: u16,
    candidates: &[CrossingCandidate],
) -> CrossingResolution {
    let src_w = source.width_dip.max(1);
    let src_h = source.height_dip.max(1);
    // Saturating throughout: desk coordinates come from persisted
    // config / UI saves and are not range-checked on every path, so
    // an extreme value must resolve as "wall", never overflow-panic
    // the capture loop (debug) or wrap into a phantom seam (release).
    let along_dip = match edge {
        ScreenEdge::Left | ScreenEdge::Right => {
            source.y_dip.saturating_add(scale_norm(norm_q16, src_h))
        }
        ScreenEdge::Top | ScreenEdge::Bottom => {
            source.x_dip.saturating_add(scale_norm(norm_q16, src_w))
        }
    };

    let mut best: Option<(i32, bool, usize)> = None; // (abs gap, same_host, index)
    for (index, cand) in candidates.iter().enumerate() {
        let r = cand.rect;
        let cand_w = r.width_dip.max(1);
        let cand_h = r.height_dip.max(1);
        let gap = match edge {
            ScreenEdge::Right => r.x_dip.saturating_sub(source.x_dip.saturating_add(src_w)),
            ScreenEdge::Left => source.x_dip.saturating_sub(r.x_dip.saturating_add(cand_w)),
            ScreenEdge::Bottom => r.y_dip.saturating_sub(source.y_dip.saturating_add(src_h)),
            ScreenEdge::Top => source.y_dip.saturating_sub(r.y_dip.saturating_add(cand_h)),
        };
        if gap.unsigned_abs() > MAX_SEAM_GAP_DIP as u32 {
            continue;
        }
        let (span_start, span_len) = match edge {
            ScreenEdge::Left | ScreenEdge::Right => (r.y_dip, cand_h),
            ScreenEdge::Top | ScreenEdge::Bottom => (r.x_dip, cand_w),
        };
        if along_dip < span_start || along_dip > span_start.saturating_add(span_len) {
            continue;
        }
        let better = match best {
            None => true,
            Some((best_gap, best_same_host, _)) => {
                gap.abs() < best_gap || (gap.abs() == best_gap && cand.same_host && !best_same_host)
            }
        };
        if better {
            best = Some((gap.abs(), cand.same_host, index));
        }
    }

    let Some((_, same_host, index)) = best else {
        return CrossingResolution::NoNeighbor;
    };
    if same_host {
        return CrossingResolution::SameHostNeighbor;
    }

    let target = candidates[index].rect;
    let tw = (target.phys_width as i32).max(1);
    let th = (target.phys_height as i32).max(1);
    // Position along the target's mating edge, converted to physical
    // pixels. Using the desk-space crossing point (rather than
    // re-normalizing against the source) keeps the cursor at the same
    // physical height/width when the monitors differ in size or offset.
    let (entry_x_px, entry_y_px) = match edge {
        ScreenEdge::Right | ScreenEdge::Left => {
            let span = i64::from(target.height_dip.max(1));
            let offset = i64::from(along_dip.saturating_sub(target.y_dip)).clamp(0, span);
            let y = (offset * i64::from(th) / span) as i32;
            let x = if edge == ScreenEdge::Right {
                ENTRY_INSET_PX
            } else {
                tw - ENTRY_INSET_PX - 1
            };
            (x, y)
        }
        ScreenEdge::Bottom | ScreenEdge::Top => {
            let span = i64::from(target.width_dip.max(1));
            let offset = i64::from(along_dip.saturating_sub(target.x_dip)).clamp(0, span);
            let x = (offset * i64::from(tw) / span) as i32;
            let y = if edge == ScreenEdge::Bottom {
                ENTRY_INSET_PX
            } else {
                th - ENTRY_INSET_PX - 1
            };
            (x, y)
        }
    };
    CrossingResolution::Cross {
        index,
        entry_x_px: entry_x_px.clamp(0, tw - 1),
        entry_y_px: entry_y_px.clamp(0, th - 1),
    }
}

fn scale_norm(norm_q16: u16, len_dip: i32) -> i32 {
    ((u64::from(norm_q16) * (len_dip.max(1) as u64)) / 65535) as i32
}

#[cfg(test)]
mod tests {
    use super::{
        CrossingCandidate, CrossingResolution, DeskRect, ENTRY_INSET_PX, resolve_crossing,
    };
    use driftpad_protocol::ScreenEdge;

    const MID: u16 = 32768;

    fn rect(x: i32, y: i32) -> DeskRect {
        DeskRect {
            x_dip: x,
            y_dip: y,
            width_dip: 1920,
            height_dip: 1080,
            phys_width: 1920,
            phys_height: 1080,
        }
    }

    fn peer(x: i32, y: i32) -> CrossingCandidate {
        CrossingCandidate {
            rect: rect(x, y),
            same_host: false,
        }
    }

    fn cross_index(res: CrossingResolution) -> (usize, i32, i32) {
        match res {
            CrossingResolution::Cross {
                index,
                entry_x_px,
                entry_y_px,
            } => (index, entry_x_px, entry_y_px),
            other => panic!("expected Cross, got {other:?}"),
        }
    }

    #[test]
    fn peer_on_right_crosses_right_and_returns_left() {
        let local = rect(0, 0);
        let remote = peer(1920, 0);
        let (idx, ex, ey) = cross_index(resolve_crossing(local, ScreenEdge::Right, MID, &[remote]));
        assert_eq!(idx, 0);
        assert_eq!(ex, ENTRY_INSET_PX, "enters through peer's left edge");
        assert!((530..=550).contains(&ey), "mid-height entry, got {ey}");

        // Return: pushing through the peer's left edge crosses back into
        // the local monitor through its right edge.
        let (idx, ex, _) = cross_index(resolve_crossing(
            remote.rect,
            ScreenEdge::Left,
            MID,
            &[peer(0, 0)],
        ));
        assert_eq!(idx, 0);
        assert_eq!(ex, 1920 - ENTRY_INSET_PX - 1);
    }

    #[test]
    fn cursor_chains_across_multiple_clients() {
        // Desk: C | A | B | D in a row. From B's right edge the
        // cursor crosses into D (not back to A); from B's left edge
        // into A; from A's left edge into C.
        let a = rect(0, 0);
        let b = peer(1920, 0);
        let c = peer(-1920, 0);
        let d = peer(3840, 0);
        let (idx, ex, _) = cross_index(resolve_crossing(
            b.rect,
            ScreenEdge::Right,
            MID,
            &[peer(0, 0), d],
        ));
        assert_eq!(idx, 1, "B right -> D");
        assert_eq!(ex, ENTRY_INSET_PX);
        let (idx, ex, _) = cross_index(resolve_crossing(
            b.rect,
            ScreenEdge::Left,
            MID,
            &[peer(0, 0), d],
        ));
        assert_eq!(idx, 0, "B left -> A");
        assert_eq!(ex, 1920 - ENTRY_INSET_PX - 1);
        let (idx, _, _) = cross_index(resolve_crossing(a, ScreenEdge::Left, MID, &[b, c, d]));
        assert_eq!(idx, 1, "A left -> C");
        let (idx, _, _) = cross_index(resolve_crossing(a, ScreenEdge::Right, MID, &[b, c, d]));
        assert_eq!(idx, 0, "A right -> B");
    }

    #[test]
    fn peer_on_left_crosses_left_and_returns_right() {
        let local = rect(0, 0);
        let remote = peer(-1920, 0);
        let (_, ex, _) = cross_index(resolve_crossing(local, ScreenEdge::Left, MID, &[remote]));
        assert_eq!(
            ex,
            1920 - ENTRY_INSET_PX - 1,
            "enters through peer's right edge"
        );
        // The right edge is a wall: arrangement decides, not a hardcoded side.
        assert_eq!(
            resolve_crossing(local, ScreenEdge::Right, MID, &[remote]),
            CrossingResolution::NoNeighbor
        );
        let (_, ex, _) = cross_index(resolve_crossing(
            remote.rect,
            ScreenEdge::Right,
            MID,
            &[peer(0, 0)],
        ));
        assert_eq!(
            ex, ENTRY_INSET_PX,
            "return enters local through its left edge"
        );
    }

    #[test]
    fn peer_on_top_crosses_top_and_returns_bottom() {
        let local = rect(0, 0);
        let remote = peer(0, -1080);
        let (_, ex, ey) = cross_index(resolve_crossing(local, ScreenEdge::Top, MID, &[remote]));
        assert_eq!(
            ey,
            1080 - ENTRY_INSET_PX - 1,
            "enters through peer's bottom edge"
        );
        assert!((950..=970).contains(&ex), "mid-width entry, got {ex}");
        assert_eq!(
            resolve_crossing(local, ScreenEdge::Bottom, MID, &[remote]),
            CrossingResolution::NoNeighbor
        );
        let (_, _, ey) = cross_index(resolve_crossing(
            remote.rect,
            ScreenEdge::Bottom,
            MID,
            &[peer(0, 0)],
        ));
        assert_eq!(
            ey, ENTRY_INSET_PX,
            "return enters local through its top edge"
        );
    }

    #[test]
    fn peer_on_bottom_crosses_bottom_and_returns_top() {
        let local = rect(0, 0);
        let remote = peer(0, 1080);
        let (_, _, ey) = cross_index(resolve_crossing(local, ScreenEdge::Bottom, MID, &[remote]));
        assert_eq!(ey, ENTRY_INSET_PX, "enters through peer's top edge");
        assert_eq!(
            resolve_crossing(local, ScreenEdge::Top, MID, &[remote]),
            CrossingResolution::NoNeighbor
        );
        let (_, _, ey) = cross_index(resolve_crossing(
            remote.rect,
            ScreenEdge::Top,
            MID,
            &[peer(0, 0)],
        ));
        assert_eq!(
            ey,
            1080 - ENTRY_INSET_PX - 1,
            "return enters local through its bottom edge"
        );
    }

    #[test]
    fn offset_peer_only_crosses_where_seam_segment_overlaps() {
        // Peer on the right but shifted down half a screen: the top half of
        // the local right edge faces empty desk and must be a wall.
        let local = rect(0, 0);
        let remote = peer(1920, 540);
        assert_eq!(
            resolve_crossing(local, ScreenEdge::Right, 6553, &[remote]), // ~10% height
            CrossingResolution::NoNeighbor
        );
        // ~75% height is inside the shared segment and crosses, landing at
        // the matching height on the peer (810 - 540 = 270px down).
        let (_, _, ey) = cross_index(resolve_crossing(local, ScreenEdge::Right, 49151, &[remote]));
        assert!(
            (260..=280).contains(&ey),
            "seam-relative entry height, got {ey}"
        );
    }

    #[test]
    fn same_host_neighbor_blocks_only_its_own_segment() {
        let local = rect(0, 0);
        let same_host = CrossingCandidate {
            rect: rect(1920, 0),
            same_host: true,
        };
        assert_eq!(
            resolve_crossing(local, ScreenEdge::Right, MID, &[same_host]),
            CrossingResolution::SameHostNeighbor
        );
        // A peer below the same-host monitor still receives crossings on
        // the part of the edge the same-host monitor does not cover.
        let mut small_same = same_host;
        small_same.rect.height_dip = 540;
        small_same.rect.phys_height = 540;
        let remote = peer(1920, 540);
        let (idx, _, _) = cross_index(resolve_crossing(
            local,
            ScreenEdge::Right,
            49151,
            &[small_same, remote],
        ));
        assert_eq!(idx, 1);
    }

    #[test]
    fn gap_tolerance_and_nearest_candidate_win() {
        let local = rect(0, 0);
        // 100 DIP gap: not a seam.
        assert_eq!(
            resolve_crossing(local, ScreenEdge::Right, MID, &[peer(2020, 0)]),
            CrossingResolution::NoNeighbor
        );
        // Two peers on the right at different gaps: nearest wins.
        let near = peer(1920, 0);
        let far = peer(1950, 0);
        let (idx, _, _) = cross_index(resolve_crossing(
            local,
            ScreenEdge::Right,
            MID,
            &[far, near],
        ));
        assert_eq!(idx, 1);
    }

    #[test]
    fn extreme_desk_coordinates_are_walls_not_overflows() {
        // Persisted/UI desk coords are not range-checked on every
        // path; i32 extremes must not panic or wrap into a seam.
        let local = rect(i32::MAX - 100, i32::MIN + 100);
        assert_eq!(
            resolve_crossing(local, ScreenEdge::Right, MID, &[peer(i32::MIN, 0)]),
            CrossingResolution::NoNeighbor
        );
        assert_eq!(
            resolve_crossing(local, ScreenEdge::Bottom, MID, &[peer(0, i32::MAX)]),
            CrossingResolution::NoNeighbor
        );
        let local = rect(i32::MIN + 100, i32::MAX - 100);
        assert_eq!(
            resolve_crossing(local, ScreenEdge::Left, MID, &[peer(i32::MAX, 0)]),
            CrossingResolution::NoNeighbor
        );
        assert_eq!(
            resolve_crossing(local, ScreenEdge::Top, MID, &[peer(0, i32::MIN)]),
            CrossingResolution::NoNeighbor
        );
    }
}
