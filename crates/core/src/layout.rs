//! Pure mixed-DPI virtual desk layout geometry, edge seams, and corner dead-zones.

use core::fmt;

use driftpad_protocol::{MonitorId, MonitorSpec, PeerId, ProtocolError, ScreenEdge};

/// Default corner dead-zone size in logical DIPs (prevents accidental switching on window close corners).
pub const DEFAULT_CORNER_DEAD_ZONE_DIP: i32 = 8;
/// Default tolerance in logical DIPs when matching two touching monitor edges.
pub const DEFAULT_SEAM_SNAP_TOLERANCE_DIP: i32 = 4;

/// Logical DIP rectangle on the virtual desk arrangement canvas.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DipRect {
    /// Left X coordinate in logical DIPs.
    pub x: i32,
    /// Top Y coordinate in logical DIPs.
    pub y: i32,
    /// Width in logical DIPs (`>= 1`).
    pub width: i32,
    /// Height in logical DIPs (`>= 1`).
    pub height: i32,
}

impl DipRect {
    /// Exclusive right edge X coordinate in logical DIPs.
    #[must_use]
    pub const fn right(self) -> i32 {
        self.x.saturating_add(self.width)
    }

    /// Exclusive bottom edge Y coordinate in logical DIPs.
    #[must_use]
    pub const fn bottom(self) -> i32 {
        self.y.saturating_add(self.height)
    }
}

/// Converts a physical pixel span and DPI scale percentage (`100` = 1.0x) into logical DIPs.
#[must_use]
pub const fn phys_to_dip(phys_len: u32, scale_percent: u16) -> i32 {
    let scale = if scale_percent == 0 {
        100u64
    } else {
        scale_percent as u64
    };
    let numer = (phys_len as u64)
        .saturating_mul(100)
        .saturating_add(scale / 2);
    let dip = numer / scale;
    if dip == 0 {
        1
    } else if dip > i32::MAX as u64 {
        i32::MAX
    } else {
        dip as i32
    }
}

/// A peer's monitor placed on the virtual desk arrangement canvas.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PlacedMonitor {
    /// Owning peer identifier.
    pub peer_id: PeerId,
    /// Physical geometry and DPI scale reported by the peer.
    pub spec: MonitorSpec,
    /// Left X position on the virtual desk in logical DIPs.
    pub desk_x_dip: i32,
    /// Top Y position on the virtual desk in logical DIPs.
    pub desk_y_dip: i32,
}

impl PlacedMonitor {
    /// Returns this monitor's logical DIP rectangle on the virtual desk.
    #[must_use]
    pub const fn dip_rect(&self) -> DipRect {
        DipRect {
            x: self.desk_x_dip,
            y: self.desk_y_dip,
            width: phys_to_dip(self.spec.phys_width, self.spec.scale_percent),
            height: phys_to_dip(self.spec.phys_height, self.spec.scale_percent),
        }
    }
}

/// Result of attempting to cross a monitor edge on the virtual desk.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EdgeCrossing {
    /// No neighboring monitor touches that segment of the edge.
    NoNeighbor,
    /// Crossing was blocked because the cursor hit within the corner dead-zone.
    BlockedCornerDeadZone,
    /// Crossing succeeded onto the target monitor at monitor-local physical coordinates.
    Target {
        /// Owning peer of the target monitor.
        peer_id: PeerId,
        /// Target monitor identifier.
        monitor_id: MonitorId,
        /// Entry X coordinate in target monitor-local physical pixels.
        phys_x: i32,
        /// Entry Y coordinate in target monitor-local physical pixels.
        phys_y: i32,
    },
}

/// Result of stepping a cursor within a single peer's monitor set.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CursorStep {
    /// Active monitor after applying the delta.
    pub monitor_id: MonitorId,
    /// Clamped monitor-local physical X coordinate.
    pub phys_x: i32,
    /// Clamped monitor-local physical Y coordinate.
    pub phys_y: i32,
    /// Outer peer edge hit, if any, along with normalized edge position (`0..=65535`).
    pub hit_edge: Option<(ScreenEdge, u16)>,
}

/// Errors produced when mutating a [`VirtualDesk`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LayoutError {
    /// Monitor specification failed protocol validation.
    InvalidMonitor(ProtocolError),
    /// Negative dead-zone or tolerance parameter.
    InvalidConfig,
}

impl fmt::Display for LayoutError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidMonitor(err) => write!(f, "invalid monitor in layout: {err}"),
            Self::InvalidConfig => write!(f, "invalid virtual desk layout configuration"),
        }
    }
}

impl std::error::Error for LayoutError {}

fn clamp_norm_q16(pos: i32, span: u32) -> u16 {
    if span <= 1 {
        return 0;
    }
    let max_idx = (span - 1) as i64;
    let clamped = i64::from(pos).clamp(0, max_idx);
    ((clamped * 65_535 + max_idx / 2) / max_idx).clamp(0, 65_535) as u16
}

fn norm_q16_to_dip_offset(norm_pos_q16: u16, edge_len_dip: i32) -> i32 {
    if edge_len_dip <= 1 {
        return 0;
    }
    let max_idx = i64::from(edge_len_dip - 1);
    ((i64::from(norm_pos_q16) * max_idx + 32_767) / 65_535).clamp(0, max_idx) as i32
}

fn dip_offset_to_phys(offset_dip: i32, span_dip: i32, span_phys: u32) -> i32 {
    if span_phys <= 1 || span_dip <= 1 {
        return 0;
    }
    let max_dip = i64::from(span_dip - 1);
    let clamped_dip = i64::from(offset_dip).clamp(0, max_dip);
    let max_phys = i64::from(span_phys - 1);
    ((clamped_dip * max_phys + max_dip / 2) / max_dip).clamp(0, max_phys) as i32
}

/// Virtual desk holding all arranged peer monitors in logical DIP coordinates.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VirtualDesk {
    monitors: Vec<PlacedMonitor>,
    corner_dead_zone_dip: i32,
    seam_snap_tolerance_dip: i32,
}

impl Default for VirtualDesk {
    fn default() -> Self {
        Self::new()
    }
}

impl VirtualDesk {
    /// Creates an empty virtual desk with default corner dead-zone and snap tolerance.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            monitors: Vec::new(),
            corner_dead_zone_dip: DEFAULT_CORNER_DEAD_ZONE_DIP,
            seam_snap_tolerance_dip: DEFAULT_SEAM_SNAP_TOLERANCE_DIP,
        }
    }

    /// Configures corner dead-zone and seam snap tolerance in logical DIPs.
    ///
    /// # Errors
    /// Returns [`LayoutError::InvalidConfig`] if either value is negative.
    pub fn set_edge_tuning(
        &mut self,
        corner_dead_zone_dip: i32,
        seam_snap_tolerance_dip: i32,
    ) -> Result<(), LayoutError> {
        if corner_dead_zone_dip < 0 || seam_snap_tolerance_dip < 0 {
            return Err(LayoutError::InvalidConfig);
        }
        self.corner_dead_zone_dip = corner_dead_zone_dip;
        self.seam_snap_tolerance_dip = seam_snap_tolerance_dip;
        Ok(())
    }

    /// Returns all currently placed monitors.
    #[must_use]
    pub fn monitors(&self) -> &[PlacedMonitor] {
        &self.monitors
    }

    /// Inserts or replaces a placed monitor identified by `(peer_id, spec.id)`.
    ///
    /// # Errors
    /// Returns [`LayoutError::InvalidMonitor`] if the monitor spec fails validation.
    pub fn upsert_monitor(&mut self, placed: PlacedMonitor) -> Result<(), LayoutError> {
        placed
            .spec
            .validate()
            .map_err(LayoutError::InvalidMonitor)?;
        if let Some(existing) = self
            .monitors
            .iter_mut()
            .find(|m| m.peer_id == placed.peer_id && m.spec.id == placed.spec.id)
        {
            *existing = placed;
        } else {
            self.monitors.push(placed);
        }
        Ok(())
    }

    /// Removes all monitors belonging to `peer_id`. Returns `true` if any monitor was removed.
    pub fn remove_peer(&mut self, peer_id: PeerId) -> bool {
        let before = self.monitors.len();
        self.monitors.retain(|m| m.peer_id != peer_id);
        self.monitors.len() != before
    }

    /// Applies a runtime monitor hotplug update for `peer_id`.
    ///
    /// Preserves existing desk anchors for monitors whose [`MonitorId`] remains present,
    /// places newly added monitors adjacent to the right edge of the peer's existing span,
    /// and returns `true` if any previously placed monitor for `peer_id` was removed.
    ///
    /// # Errors
    /// Returns [`LayoutError::InvalidMonitor`] if any incoming [`MonitorSpec`] is invalid.
    pub fn update_peer_monitors(
        &mut self,
        peer_id: PeerId,
        specs: &[MonitorSpec],
        default_anchor_dip: (i32, i32),
    ) -> Result<bool, LayoutError> {
        for spec in specs {
            spec.validate().map_err(LayoutError::InvalidMonitor)?;
        }

        let old: Vec<PlacedMonitor> = self
            .monitors
            .iter()
            .copied()
            .filter(|m| m.peer_id == peer_id)
            .collect();

        let removed_any = old
            .iter()
            .any(|prev| !specs.iter().any(|s| s.id == prev.spec.id));

        self.monitors.retain(|m| m.peer_id != peer_id);

        let mut next_x = default_anchor_dip.0;
        let anchor_y = default_anchor_dip.1;
        for spec in specs {
            let placed = if let Some(prev) = old.iter().find(|m| m.spec.id == spec.id) {
                PlacedMonitor {
                    peer_id,
                    spec: *spec,
                    desk_x_dip: prev.desk_x_dip,
                    desk_y_dip: prev.desk_y_dip,
                }
            } else {
                let p = PlacedMonitor {
                    peer_id,
                    spec: *spec,
                    desk_x_dip: next_x,
                    desk_y_dip: anchor_y,
                };
                next_x = p.dip_rect().right();
                p
            };
            next_x = next_x.max(placed.dip_rect().right());
            self.monitors.push(placed);
        }

        Ok(removed_any)
    }

    /// Looks up a placed monitor by `(peer_id, monitor_id)`.
    #[must_use]
    pub fn find_monitor(&self, peer_id: PeerId, monitor_id: MonitorId) -> Option<&PlacedMonitor> {
        self.monitors
            .iter()
            .find(|m| m.peer_id == peer_id && m.spec.id == monitor_id)
    }

    /// Returns the first monitor registered for `peer_id`, if any.
    #[must_use]
    pub fn first_monitor_for_peer(&self, peer_id: PeerId) -> Option<&PlacedMonitor> {
        self.monitors.iter().find(|m| m.peer_id == peer_id)
    }

    /// Advances a cursor by `(dx_px, dy_px)` within `peer_id`'s monitors.
    ///
    /// Seamlessly crosses internal seams between multiple monitors belonging to the same peer,
    /// and clamps + reports `hit_edge` when colliding with an outer boundary of that peer.
    #[must_use]
    pub fn advance_cursor_within_peer(
        &self,
        peer_id: PeerId,
        current_monitor: MonitorId,
        x_px: i32,
        y_px: i32,
        dx_px: i32,
        dy_px: i32,
    ) -> CursorStep {
        let Some(mon) = self.find_monitor(peer_id, current_monitor) else {
            return CursorStep {
                monitor_id: current_monitor,
                phys_x: x_px,
                phys_y: y_px,
                hit_edge: None,
            };
        };

        let w = mon.spec.phys_width as i32;
        let h = mon.spec.phys_height as i32;
        let nx = x_px.saturating_add(dx_px);
        let ny = y_px.saturating_add(dy_px);

        let candidate_edge = if nx < 0 {
            Some((ScreenEdge::Left, clamp_norm_q16(ny, mon.spec.phys_height)))
        } else if nx >= w {
            Some((ScreenEdge::Right, clamp_norm_q16(ny, mon.spec.phys_height)))
        } else if ny < 0 {
            Some((ScreenEdge::Top, clamp_norm_q16(nx, mon.spec.phys_width)))
        } else if ny >= h {
            Some((ScreenEdge::Bottom, clamp_norm_q16(nx, mon.spec.phys_width)))
        } else {
            None
        };

        if let Some((edge, norm_q16)) = candidate_edge {
            if let EdgeCrossing::Target {
                peer_id: target_peer,
                monitor_id: target_mon,
                phys_x,
                phys_y,
            } = self.resolve_edge_crossing_inner(peer_id, current_monitor, edge, norm_q16, true)
                && target_peer == peer_id
            {
                return CursorStep {
                    monitor_id: target_mon,
                    phys_x,
                    phys_y,
                    hit_edge: None,
                };
            }

            return CursorStep {
                monitor_id: current_monitor,
                phys_x: nx.clamp(0, w - 1),
                phys_y: ny.clamp(0, h - 1),
                hit_edge: Some((edge, norm_q16)),
            };
        }

        CursorStep {
            monitor_id: current_monitor,
            phys_x: nx,
            phys_y: ny,
            hit_edge: None,
        }
    }

    /// Resolves a cross-monitor or cross-peer edge crossing, enforcing corner dead-zones.
    #[must_use]
    pub fn resolve_edge_crossing(
        &self,
        from_peer: PeerId,
        from_monitor: MonitorId,
        edge: ScreenEdge,
        norm_pos_q16: u16,
    ) -> EdgeCrossing {
        self.resolve_edge_crossing_inner(from_peer, from_monitor, edge, norm_pos_q16, false)
    }

    fn resolve_edge_crossing_inner(
        &self,
        from_peer: PeerId,
        from_monitor: MonitorId,
        edge: ScreenEdge,
        norm_pos_q16: u16,
        same_peer_only: bool,
    ) -> EdgeCrossing {
        let Some(src) = self.find_monitor(from_peer, from_monitor) else {
            return EdgeCrossing::NoNeighbor;
        };
        let src_rect = src.dip_rect();

        let (edge_len_dip, cross_dip) = match edge {
            ScreenEdge::Left | ScreenEdge::Right => {
                let offset = norm_q16_to_dip_offset(norm_pos_q16, src_rect.height);
                (src_rect.height, src_rect.y.saturating_add(offset))
            }
            ScreenEdge::Top | ScreenEdge::Bottom => {
                let offset = norm_q16_to_dip_offset(norm_pos_q16, src_rect.width);
                (src_rect.width, src_rect.x.saturating_add(offset))
            }
        };

        if !same_peer_only && edge_len_dip > self.corner_dead_zone_dip.saturating_mul(2) {
            let offset_dip = norm_q16_to_dip_offset(norm_pos_q16, edge_len_dip);
            if offset_dip < self.corner_dead_zone_dip
                || offset_dip >= edge_len_dip - self.corner_dead_zone_dip
            {
                return EdgeCrossing::BlockedCornerDeadZone;
            }
        }

        for candidate in &self.monitors {
            if candidate.peer_id == from_peer && candidate.spec.id == from_monitor {
                continue;
            }
            if same_peer_only && candidate.peer_id != from_peer {
                continue;
            }

            let dst_rect = candidate.dip_rect();
            let touches = match edge {
                ScreenEdge::Right => {
                    (src_rect.right().saturating_sub(dst_rect.x)).abs()
                        <= self.seam_snap_tolerance_dip
                        && cross_dip >= dst_rect.y
                        && cross_dip < dst_rect.bottom()
                }
                ScreenEdge::Left => {
                    (src_rect.x.saturating_sub(dst_rect.right())).abs()
                        <= self.seam_snap_tolerance_dip
                        && cross_dip >= dst_rect.y
                        && cross_dip < dst_rect.bottom()
                }
                ScreenEdge::Bottom => {
                    (src_rect.bottom().saturating_sub(dst_rect.y)).abs()
                        <= self.seam_snap_tolerance_dip
                        && cross_dip >= dst_rect.x
                        && cross_dip < dst_rect.right()
                }
                ScreenEdge::Top => {
                    (src_rect.y.saturating_sub(dst_rect.bottom())).abs()
                        <= self.seam_snap_tolerance_dip
                        && cross_dip >= dst_rect.x
                        && cross_dip < dst_rect.right()
                }
            };

            if !touches {
                continue;
            }

            let (phys_x, phys_y) = match edge {
                ScreenEdge::Right => (
                    1i32.min(candidate.spec.phys_width.saturating_sub(1) as i32),
                    dip_offset_to_phys(
                        cross_dip - dst_rect.y,
                        dst_rect.height,
                        candidate.spec.phys_height,
                    ),
                ),
                ScreenEdge::Left => (
                    candidate.spec.phys_width.saturating_sub(2) as i32,
                    dip_offset_to_phys(
                        cross_dip - dst_rect.y,
                        dst_rect.height,
                        candidate.spec.phys_height,
                    ),
                ),
                ScreenEdge::Bottom => (
                    dip_offset_to_phys(
                        cross_dip - dst_rect.x,
                        dst_rect.width,
                        candidate.spec.phys_width,
                    ),
                    1i32.min(candidate.spec.phys_height.saturating_sub(1) as i32),
                ),
                ScreenEdge::Top => (
                    dip_offset_to_phys(
                        cross_dip - dst_rect.x,
                        dst_rect.width,
                        candidate.spec.phys_width,
                    ),
                    candidate.spec.phys_height.saturating_sub(2) as i32,
                ),
            };

            return EdgeCrossing::Target {
                peer_id: candidate.peer_id,
                monitor_id: candidate.spec.id,
                phys_x,
                phys_y,
            };
        }

        EdgeCrossing::NoNeighbor
    }
}

#[cfg(test)]
mod tests {
    use super::{EdgeCrossing, PlacedMonitor, VirtualDesk, phys_to_dip};
    use driftpad_protocol::{MonitorId, MonitorSpec, PeerId, ScreenEdge};

    fn make_mixed_dpi_desk() -> (VirtualDesk, PeerId, PeerId) {
        let server = PeerId([1u8; 16]);
        let client = PeerId([2u8; 16]);
        let mut desk = VirtualDesk::new();

        // Server: 1080p @ 100% -> 1920x1080 DIP at (0, 0)
        desk.upsert_monitor(PlacedMonitor {
            peer_id: server,
            spec: MonitorSpec {
                id: MonitorId(1),
                phys_x: 0,
                phys_y: 0,
                phys_width: 1920,
                phys_height: 1080,
                scale_percent: 100,
            },
            desk_x_dip: 0,
            desk_y_dip: 0,
        })
        .unwrap();

        // Client: 4K @ 200% -> 1920x1080 DIP at (1920, 0)
        desk.upsert_monitor(PlacedMonitor {
            peer_id: client,
            spec: MonitorSpec {
                id: MonitorId(10),
                phys_x: 0,
                phys_y: 0,
                phys_width: 3840,
                phys_height: 2160,
                scale_percent: 200,
            },
            desk_x_dip: 1920,
            desk_y_dip: 0,
        })
        .unwrap();

        (desk, server, client)
    }

    #[test]
    fn mixed_dpi_crossing_preserves_proportional_vertical_position() {
        assert_eq!(phys_to_dip(3840, 200), 1920);
        let (desk, server, client) = make_mixed_dpi_desk();

        // Midpoint of server right edge -> midpoint of client 4K left edge
        let crossing = desk.resolve_edge_crossing(server, MonitorId(1), ScreenEdge::Right, 32_768);
        match crossing {
            EdgeCrossing::Target {
                peer_id,
                monitor_id,
                phys_x,
                phys_y,
            } => {
                assert_eq!(peer_id, client);
                assert_eq!(monitor_id, MonitorId(10));
                assert_eq!(phys_x, 1);
                assert!((phys_y - 1080).abs() <= 2);
            }
            other => panic!("expected target crossing, got {other:?}"),
        }

        // Crossing back from client 4K midpoint -> server 1080p midpoint
        let back = desk.resolve_edge_crossing(client, MonitorId(10), ScreenEdge::Left, 32_768);
        match back {
            EdgeCrossing::Target {
                peer_id,
                monitor_id,
                phys_x,
                phys_y,
            } => {
                assert_eq!(peer_id, server);
                assert_eq!(monitor_id, MonitorId(1));
                assert_eq!(phys_x, 1918);
                assert!((phys_y - 540).abs() <= 2);
            }
            other => panic!("expected return target, got {other:?}"),
        }
    }

    #[test]
    fn corner_dead_zone_blocks_top_right_window_close_area() {
        let (desk, server, _) = make_mixed_dpi_desk();
        // norm_pos_q16 = 0 is top corner (within 8 DIP dead-zone)
        assert_eq!(
            desk.resolve_edge_crossing(server, MonitorId(1), ScreenEdge::Right, 0),
            EdgeCrossing::BlockedCornerDeadZone
        );
        // Bottom corner also blocked
        assert_eq!(
            desk.resolve_edge_crossing(server, MonitorId(1), ScreenEdge::Right, 65_535),
            EdgeCrossing::BlockedCornerDeadZone
        );
    }

    #[test]
    fn hotplug_removal_reports_removed_monitor() {
        let (mut desk, _, client) = make_mixed_dpi_desk();
        let removed = desk.update_peer_monitors(client, &[], (1920, 0)).unwrap();
        assert!(removed);
        assert!(desk.first_monitor_for_peer(client).is_none());
    }
}
