//! Stage 36 — Vertex Edit MVP.
//!
//! Pure math + selection primitives. Each function in this module is a
//! library-grade unit testable building block; the integration glue (App
//! input handling, overlay rendering, command dispatch) lives outside.
//!

use std::collections::BTreeMap;

use glam::{EulerRot, Mat4, Quat, Vec4};
use serde::{Deserialize, Serialize};

// ── Chunk 1 — Screen-space projection ─────────────────────────────────────────

/// Project a world-space point to screen pixel coordinates.
///
/// Returns `None` if the point is at or behind the camera plane (post-projection
/// w ≤ 0). The returned screen coordinates use the convention `(0, 0) = top-left`
/// and `(viewport.x, viewport.y) = bottom-right` of the render target — matching
/// the cursor position values winit and egui give us.
///
/// The returned point may lie outside `[0, viewport.x] × [0, viewport.y]` for
/// points that are in front of the camera but outside the visible frustum;
/// callers decide what "off-screen" means.
pub fn project_to_screen(world: [f32; 3], view_proj: Mat4, viewport: [f32; 2]) -> Option<[f32; 2]> {
    let clip = view_proj * Vec4::new(world[0], world[1], world[2], 1.0);
    if clip.w <= 0.0 {
        return None;
    }
    let ndc_x = clip.x / clip.w;
    let ndc_y = clip.y / clip.w;
    let screen_x = (ndc_x * 0.5 + 0.5) * viewport[0];
    // NDC.y points up; screen.y points down → flip
    let screen_y = (1.0 - (ndc_y * 0.5 + 0.5)) * viewport[1];
    Some([screen_x, screen_y])
}

// ── Chunk 2 — Vertex picking ──────────────────────────────────────────────────

/// Find the index of the vertex whose 2D screen projection is closest to the
/// cursor, provided it lies within `threshold_px`. Vertices that project to
/// `None` (behind the camera) are skipped. Ties are resolved by returning the
/// lowest index — making the function deterministic regardless of iteration
/// order changes.
pub fn pick_nearest_vertex(
    cursor: [f32; 2],
    screen_positions: &[Option<[f32; 2]>],
    threshold_px: f32,
) -> Option<usize> {
    let threshold_sq = threshold_px * threshold_px;
    let mut best: Option<(usize, f32)> = None;
    for (idx, slot) in screen_positions.iter().enumerate() {
        let Some(p) = slot else { continue };
        let dx = p[0] - cursor[0];
        let dy = p[1] - cursor[1];
        let d_sq = dx * dx + dy * dy;
        if d_sq > threshold_sq {
            continue;
        }
        match best {
            None => best = Some((idx, d_sq)),
            Some((_, best_d_sq)) if d_sq < best_d_sq => best = Some((idx, d_sq)),
            _ => {}
        }
    }
    best.map(|(idx, _)| idx)
}

// ── Chunk 3 — View-plane drag ─────────────────────────────────────────────────

/// Compute the world-space translation that should be applied to a vertex when
/// the cursor is dragged from `cursor_start` to `cursor_now`. The vertex is
/// kept on the camera ray at its original depth (i.e. the "view plane" passing
/// through the anchor and perpendicular to the camera's view direction).
///
/// Inputs:
/// - `cursor_start`, `cursor_now` — screen-space pixel coordinates
///   (top-left origin, Y-down) — matching what winit / egui report.
/// - `anchor_world` — current world-space position of the vertex.
/// - `view_proj` / `view_proj_inv` — caller-supplied; we don't invert here so
///   the caller can cache the inverse across many vertices in one drag frame.
/// - `viewport` — render-target size in pixels.
///
/// Returns `[0, 0, 0]` if the anchor is at/behind the camera (degenerate case).
pub fn drag_delta_world(
    cursor_start: [f32; 2],
    cursor_now: [f32; 2],
    anchor_world: [f32; 3],
    view_proj: Mat4,
    view_proj_inv: Mat4,
    viewport: [f32; 2],
) -> [f32; 3] {
    let anchor_clip = view_proj * Vec4::new(anchor_world[0], anchor_world[1], anchor_world[2], 1.0);
    if anchor_clip.w <= 0.0 {
        return [0.0, 0.0, 0.0];
    }
    let start = unproject_at_anchor_depth(cursor_start, anchor_clip, view_proj_inv, viewport);
    let now = unproject_at_anchor_depth(cursor_now, anchor_clip, view_proj_inv, viewport);
    [now[0] - start[0], now[1] - start[1], now[2] - start[2]]
}

/// Unproject a screen-space cursor onto the camera plane at the same depth as
/// the supplied anchor (i.e. keep `ndc.z` fixed at the anchor's value).
fn unproject_at_anchor_depth(
    cursor: [f32; 2],
    anchor_clip: Vec4,
    view_proj_inv: Mat4,
    viewport: [f32; 2],
) -> [f32; 3] {
    let ndc_x = (cursor[0] / viewport[0]) * 2.0 - 1.0;
    let ndc_y = 1.0 - (cursor[1] / viewport[1]) * 2.0;
    let ndc_z = anchor_clip.z / anchor_clip.w;
    let w = anchor_clip.w;
    let clip = Vec4::new(ndc_x * w, ndc_y * w, ndc_z * w, w);
    let world = view_proj_inv * clip;
    [world.x / world.w, world.y / world.w, world.z / world.w]
}

// ── Proportional editing (soft selection) ─────────────────────────────────────

/// Smooth radial falloff: 1 at the centre, 0 at (and beyond) the radius.
/// `t` is the normalised distance `dist / radius` in `[0, ∞)`.
pub fn falloff(t: f32) -> f32 {
    if t <= 0.0 {
        1.0
    } else if t >= 1.0 {
        0.0
    } else {
        let s = 1.0 - t * t;
        s * s // bell-shaped, smooth at both ends
    }
}

/// The diagonal length of a point set's bounding box. Used to express the brush
/// radius as a fraction of model size so it works at any scale.
pub fn bbox_diagonal(positions: &[[f32; 3]]) -> f32 {
    if positions.is_empty() {
        return 0.0;
    }
    let mut min = [f32::INFINITY; 3];
    let mut max = [f32::NEG_INFINITY; 3];
    for p in positions {
        for ((mn, mx), v) in min.iter_mut().zip(max.iter_mut()).zip(p.iter()) {
            *mn = mn.min(*v);
            *mx = mx.max(*v);
        }
    }
    let d = [max[0] - min[0], max[1] - min[1], max[2] - min[2]];
    (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt()
}

/// Compute the new positions for a *proportional* drag: the anchor vertex moves
/// by the full `world_delta`, and every other vertex within `radius` of the
/// anchor's original position moves by `world_delta * falloff(dist/radius)`.
///
/// Returns `(index, new_position)` for every affected vertex (always includes
/// the anchor). With `radius <= 0` only the anchor moves — i.e. classic
/// single-vertex editing.
pub fn proportional_offsets(
    positions: &[[f32; 3]],
    anchor: usize,
    world_delta: [f32; 3],
    radius: f32,
) -> Vec<(u32, [f32; 3])> {
    let mut out = Vec::new();
    let Some(&ap) = positions.get(anchor) else {
        return out;
    };
    if radius <= 0.0 {
        out.push((
            anchor as u32,
            [
                ap[0] + world_delta[0],
                ap[1] + world_delta[1],
                ap[2] + world_delta[2],
            ],
        ));
        return out;
    }
    for (i, p) in positions.iter().enumerate() {
        let d = [p[0] - ap[0], p[1] - ap[1], p[2] - ap[2]];
        let dist = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt();
        let w = falloff(dist / radius);
        if w > 0.0 {
            out.push((
                i as u32,
                [
                    p[0] + world_delta[0] * w,
                    p[1] + world_delta[1] * w,
                    p[2] + world_delta[2] * w,
                ],
            ));
        }
    }
    out
}

/// Apply a translate + per-axis scale to a spherical region of the mesh, with
/// the same smooth falloff toward the edge. Scaling is about `center`. Used for
/// AI-driven "improve" edits the model can target by part (e.g. "make the beak
/// longer" → scale the beak region along its axis).
///
/// Returns `(index, new_position)` for every affected vertex. `radius <= 0`
/// affects nothing.
pub fn transform_region(
    positions: &[[f32; 3]],
    center: [f32; 3],
    radius: f32,
    translation: [f32; 3],
    scale: [f32; 3],
) -> Vec<(u32, [f32; 3])> {
    let mut out = Vec::new();
    if radius <= 0.0 {
        return out;
    }
    for (i, p) in positions.iter().enumerate() {
        let d = [p[0] - center[0], p[1] - center[1], p[2] - center[2]];
        let dist = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt();
        let w = falloff(dist / radius);
        if w <= 0.0 {
            continue;
        }
        // Target = scaled about centre + translated; blend by weight so the
        // region tapers smoothly into the unchanged mesh.
        let target = [
            center[0] + d[0] * scale[0] + translation[0],
            center[1] + d[1] * scale[1] + translation[1],
            center[2] + d[2] * scale[2] + translation[2],
        ];
        out.push((
            i as u32,
            [
                p[0] + w * (target[0] - p[0]),
                p[1] + w * (target[1] - p[1]),
                p[2] + w * (target[2] - p[2]),
            ],
        ));
    }
    out
}

// ── Chunk 5 — Editable mesh state ─────────────────────────────────────────────

/// CPU-side mutable copy of the loaded mesh, used by Mesh Edit mode. Positions
/// are the editable attribute; indices fix the topology (immutable in the MVP).
/// `selected_vertex` is the single vertex the user is currently editing.
///
/// Cloning an `EditableMesh` is the unit of undo state — the App snapshots a
/// clone before each `mesh.move_vertex` command and restores it on undo.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct EditableMesh {
    pub positions: Vec<[f32; 3]>,
    pub indices: Vec<u32>,
    pub selected_vertex: Option<u32>,
    /// Model-space normals parallel to `positions`, kept so rotating a part
    /// (`part.place`) also turns its shading. Empty when the model has none
    /// to track (generated meshes, the placeholder).
    pub normals: Vec<[f32; 3]>,
    /// How each placed part sits relative to the file, accumulated over
    /// `part.place` edits (shown in the Parts panel). Absent = as loaded.
    pub part_placements: BTreeMap<String, PartPlacement>,
    /// Segmented parts, pivots and per-vertex skin influences (see
    /// `animation::segment`). Default = the model's parts as loaded.
    pub rig: animation::PartRig,
}

/// Accumulated rotation and uniform scale of a part since it was loaded.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PartPlacement {
    /// Unit quaternion `[x, y, z, w]`.
    pub rotation: [f32; 4],
    pub scale: f32,
}

impl Default for PartPlacement {
    fn default() -> Self {
        Self {
            rotation: [0.0, 0.0, 0.0, 1.0],
            scale: 1.0,
        }
    }
}

impl PartPlacement {
    /// Compose a further rotation / scale on top of this placement.
    pub fn then(self, rotation: Quat, scale: f32) -> Self {
        let combined = (rotation * Quat::from_array(self.rotation)).normalize();
        Self {
            rotation: combined.to_array(),
            scale: self.scale * scale,
        }
    }

    /// Rotation as `[x, y, z]` degrees in the `Ry * Rx * Rz` order used by
    /// `part.place` and part clips.
    pub fn euler_degrees(&self) -> [f32; 3] {
        let (y, x, z) = Quat::from_array(self.rotation).to_euler(EulerRot::YXZ);
        let tidy = |v: f32| {
            let d = v.to_degrees();
            if d.abs() < 1e-3 {
                0.0
            } else {
                d
            }
        };
        [tidy(x), tidy(y), tidy(z)]
    }

    pub fn is_identity(&self) -> bool {
        Quat::from_array(self.rotation).abs_diff_eq(Quat::IDENTITY, 1e-6)
            && (self.scale - 1.0).abs() < 1e-6
    }
}

impl EditableMesh {
    /// Replace the geometry (e.g. when a new asset loads). Always clears the
    /// current selection, since vertex indices are not stable across meshes.
    /// Normals and part placements are cleared too; see [`Self::set_normals`].
    pub fn set_geometry(&mut self, positions: Vec<[f32; 3]>, indices: Vec<u32>) {
        self.positions = positions;
        self.indices = indices;
        self.selected_vertex = None;
        self.normals.clear();
        self.part_placements.clear();
        self.rig = animation::PartRig::default();
    }

    /// Track normals (ignored unless there is one per vertex).
    pub fn set_normals(&mut self, normals: Vec<[f32; 3]>) {
        if normals.len() == self.positions.len() {
            self.normals = normals;
        } else {
            self.normals.clear();
        }
    }

    /// Move a single vertex to a new position. Returns `false` (no-op) if the
    /// index is out of range.
    pub fn move_vertex(&mut self, index: u32, new_position: [f32; 3]) -> bool {
        let idx = index as usize;
        if idx >= self.positions.len() {
            return false;
        }
        self.positions[idx] = new_position;
        true
    }
}

// ── Chunk 8 — Vertex overlay ──────────────────────────────────────────────────

/// A single vertex marker to draw over the viewport, in screen pixels.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct VertexDot {
    pub center: [f32; 2],
    pub radius: f32,
    pub selected: bool,
}

/// Compute the dots to draw for the vertex overlay. Vertices that project to
/// `None` (off-screen / behind camera) are skipped. The selected vertex gets
/// the larger `selected_radius`. Pure so it's unit-testable without an egui
/// context; the caller iterates the result and paints circles.
pub fn compute_vertex_dots(
    screen_positions: &[Option<[f32; 2]>],
    selected: Option<u32>,
    base_radius: f32,
    selected_radius: f32,
) -> Vec<VertexDot> {
    screen_positions
        .iter()
        .enumerate()
        .filter_map(|(i, slot)| {
            slot.map(|center| {
                let is_selected = selected == Some(i as u32);
                VertexDot {
                    center,
                    radius: if is_selected {
                        selected_radius
                    } else {
                        base_radius
                    },
                    selected: is_selected,
                }
            })
        })
        .collect()
}

// ── Tests ─────────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;
    use glam::Vec3;

    fn approx(a: [f32; 2], b: [f32; 2], eps: f32) -> bool {
        (a[0] - b[0]).abs() < eps && (a[1] - b[1]).abs() < eps
    }

    #[test]
    fn project_origin_with_identity_view_proj_is_viewport_centre() {
        let viewport = [800.0, 600.0];
        let result = project_to_screen([0.0, 0.0, 0.0], Mat4::IDENTITY, viewport)
            .expect("origin with identity view_proj is in front of the camera");
        assert!(
            approx(result, [400.0, 300.0], 1e-3),
            "expected centre (400, 300), got {result:?}"
        );
    }

    #[test]
    fn project_point_behind_camera_returns_none() {
        // Standard perspective camera at +Z looking down -Z; a point behind it
        // has post-projection w ≤ 0.
        let view = Mat4::look_at_rh(Vec3::new(0.0, 0.0, 5.0), Vec3::ZERO, Vec3::Y);
        let proj = Mat4::perspective_rh(60f32.to_radians(), 1.0, 0.1, 100.0);
        let view_proj = proj * view;
        // World point far behind the camera (beyond +Z 5):
        let result = project_to_screen([0.0, 0.0, 20.0], view_proj, [800.0, 600.0]);
        assert!(
            result.is_none(),
            "point behind the camera must project to None, got {result:?}"
        );
    }

    // ── Chunk 2 — Vertex picking ─────────────────────────────────────────────

    #[test]
    fn pick_returns_vertex_under_cursor() {
        let verts = vec![
            Some([100.0, 100.0]),
            Some([200.0, 200.0]),
            Some([300.0, 300.0]),
        ];
        let hit = pick_nearest_vertex([200.0, 200.0], &verts, 10.0);
        assert_eq!(hit, Some(1));
    }

    #[test]
    fn pick_returns_none_when_cursor_far_from_all_vertices() {
        let verts = vec![Some([100.0, 100.0]), Some([200.0, 200.0])];
        let hit = pick_nearest_vertex([500.0, 500.0], &verts, 10.0);
        assert_eq!(hit, None);
    }

    #[test]
    fn pick_returns_closer_of_two_vertices_within_threshold() {
        // cursor at (105, 100); vertex 0 is 5px away, vertex 1 is 8px away.
        let verts = vec![Some([100.0, 100.0]), Some([113.0, 100.0])];
        let hit = pick_nearest_vertex([105.0, 100.0], &verts, 20.0);
        assert_eq!(hit, Some(0));
    }

    #[test]
    fn pick_resolves_ties_by_lowest_index() {
        // Two vertices the exact same distance from the cursor.
        let verts = vec![Some([95.0, 100.0]), Some([105.0, 100.0])];
        let hit = pick_nearest_vertex([100.0, 100.0], &verts, 20.0);
        assert_eq!(hit, Some(0), "ties must resolve to the lowest index");
    }

    #[test]
    fn pick_skips_vertices_projected_to_none() {
        let verts = vec![None, Some([100.0, 100.0]), None];
        let hit = pick_nearest_vertex([100.0, 100.0], &verts, 5.0);
        assert_eq!(hit, Some(1));
    }

    // ── Rigorous integration: project → pick → drag round-trips ──────────────

    /// Project a world point with the shared test camera into viewport pixels.
    fn project(world: [f32; 3], vp: Mat4) -> [f32; 2] {
        project_to_screen(world, vp, [800.0, 600.0]).expect("point in front of camera")
    }

    #[test]
    fn project_then_pick_round_trips_to_same_vertex() {
        let (vp, _) = camera();
        let verts = [[0.0, 0.0, 0.0], [0.6, 0.3, 0.0], [-0.5, -0.4, 0.2]];
        let screen: Vec<Option<[f32; 2]>> = verts
            .iter()
            .map(|v| project_to_screen(*v, vp, [800.0, 600.0]))
            .collect();

        // Clicking exactly on each vertex's projection must pick that vertex.
        for (i, v) in verts.iter().enumerate() {
            let cursor = project(*v, vp);
            assert_eq!(
                pick_nearest_vertex(cursor, &screen, 8.0),
                Some(i),
                "cursor on vertex {i} should pick vertex {i}"
            );
        }
    }

    #[test]
    fn pick_misses_when_cursor_between_far_apart_vertices() {
        let (vp, _) = camera();
        let verts = [[-0.8, 0.0, 0.0], [0.8, 0.0, 0.0]];
        let screen: Vec<Option<[f32; 2]>> = verts
            .iter()
            .map(|v| project_to_screen(*v, vp, [800.0, 600.0]))
            .collect();
        // Midpoint between the two screen projections, with a tight threshold.
        let a = screen[0].unwrap();
        let b = screen[1].unwrap();
        let mid = [(a[0] + b[0]) * 0.5, (a[1] + b[1]) * 0.5];
        assert_eq!(pick_nearest_vertex(mid, &screen, 5.0), None);
    }

    #[test]
    fn drag_moves_vertex_so_it_reprojects_near_the_new_cursor() {
        // The core interactive invariant: after dragging, the vertex's new world
        // position should project back to (approximately) where the cursor is.
        let (vp, vp_inv) = camera();
        let anchor = [0.0, 0.0, 0.0];
        let cursor_start = project(anchor, vp);
        let cursor_now = [cursor_start[0] + 60.0, cursor_start[1] - 40.0];

        let world_delta =
            drag_delta_world(cursor_start, cursor_now, anchor, vp, vp_inv, [800.0, 600.0]);
        let new_world = [
            anchor[0] + world_delta[0],
            anchor[1] + world_delta[1],
            anchor[2] + world_delta[2],
        ];
        let reprojected = project(new_world, vp);
        let err = ((reprojected[0] - cursor_now[0]).powi(2)
            + (reprojected[1] - cursor_now[1]).powi(2))
        .sqrt();
        assert!(
            err < 1.0,
            "dragged vertex should reproject within 1px of the cursor, got {err}px ({reprojected:?} vs {cursor_now:?})"
        );
    }

    #[test]
    fn drag_round_trip_holds_at_off_center_camera_angle() {
        // Same invariant but from an orbited camera (yaw + pitch) and a vertex
        // away from the origin — guards against axis-alignment luck.
        let view = Mat4::look_at_rh(Vec3::new(3.0, 2.0, 4.0), Vec3::new(0.2, 0.5, -0.1), Vec3::Y);
        let proj = Mat4::perspective_rh(50f32.to_radians(), 800.0 / 600.0, 0.1, 100.0);
        let vp = proj * view;
        let vp_inv = vp.inverse();
        let anchor = [0.3, 0.7, -0.2];
        let cursor_start = project(anchor, vp);
        let cursor_now = [cursor_start[0] - 35.0, cursor_start[1] + 25.0];

        let world_delta =
            drag_delta_world(cursor_start, cursor_now, anchor, vp, vp_inv, [800.0, 600.0]);
        let new_world = [
            anchor[0] + world_delta[0],
            anchor[1] + world_delta[1],
            anchor[2] + world_delta[2],
        ];
        let reprojected = project(new_world, vp);
        let err = ((reprojected[0] - cursor_now[0]).powi(2)
            + (reprojected[1] - cursor_now[1]).powi(2))
        .sqrt();
        assert!(
            err < 1.0,
            "off-center drag should reproject within 1px, got {err}px"
        );
    }

    // ── Chunk 8 — Vertex overlay ─────────────────────────────────────────────

    #[test]
    fn vertex_dots_skip_offscreen_and_count_visible() {
        let positions = vec![Some([10.0, 10.0]), None, Some([20.0, 20.0]), None];
        let dots = compute_vertex_dots(&positions, None, 3.0, 6.0);
        assert_eq!(dots.len(), 2, "only the two Some projections are drawn");
        assert!(dots.iter().all(|d| !d.selected));
        assert!(dots.iter().all(|d| d.radius == 3.0));
    }

    #[test]
    fn vertex_dots_highlight_selected_with_larger_radius() {
        let positions = vec![Some([10.0, 10.0]), Some([20.0, 20.0]), Some([30.0, 30.0])];
        let dots = compute_vertex_dots(&positions, Some(1), 3.0, 6.0);
        assert_eq!(dots.len(), 3);
        // index 1 is selected → larger radius + flagged
        assert!(dots[1].selected);
        assert_eq!(dots[1].radius, 6.0);
        assert_eq!(dots[1].center, [20.0, 20.0]);
        // others not selected
        assert!(!dots[0].selected);
        assert!(!dots[2].selected);
    }

    #[test]
    fn vertex_dots_selected_index_skips_offscreen_correctly() {
        // Selection points at index 2, but index 1 is off-screen. The selected
        // dot must still be matched by original index, not by drawn position.
        let positions = vec![Some([0.0, 0.0]), None, Some([5.0, 5.0])];
        let dots = compute_vertex_dots(&positions, Some(2), 3.0, 6.0);
        assert_eq!(dots.len(), 2);
        // The second drawn dot corresponds to original index 2 → selected.
        assert!(dots[1].selected);
        assert_eq!(dots[1].center, [5.0, 5.0]);
    }

    // ── Proportional editing ─────────────────────────────────────────────────

    #[test]
    fn falloff_is_one_at_center_zero_at_edge_and_monotonic() {
        assert_eq!(falloff(0.0), 1.0);
        assert_eq!(falloff(1.0), 0.0);
        assert_eq!(falloff(1.5), 0.0);
        // strictly decreasing across the support
        let mut prev = falloff(0.0);
        for k in 1..=10 {
            let v = falloff(k as f32 / 10.0);
            assert!(v <= prev, "falloff must not increase");
            prev = v;
        }
    }

    #[test]
    fn proportional_radius_zero_moves_only_anchor() {
        let positions = vec![[0.0, 0.0, 0.0], [0.1, 0.0, 0.0], [0.2, 0.0, 0.0]];
        let moves = proportional_offsets(&positions, 0, [0.0, 1.0, 0.0], 0.0);
        assert_eq!(moves.len(), 1);
        assert_eq!(moves[0], (0, [0.0, 1.0, 0.0]));
    }

    #[test]
    fn proportional_moves_region_with_falloff() {
        // anchor at origin, neighbours at 0.5r and at the radius edge.
        let positions = vec![
            [0.0, 0.0, 0.0], // anchor
            [0.5, 0.0, 0.0], // half radius
            [1.0, 0.0, 0.0], // at radius edge → weight 0, excluded
            [5.0, 0.0, 0.0], // far outside → excluded
        ];
        let moves = proportional_offsets(&positions, 0, [0.0, 2.0, 0.0], 1.0);
        // anchor + the half-radius vertex (edge has weight 0, far excluded)
        let by_idx: std::collections::HashMap<u32, [f32; 3]> = moves.into_iter().collect();
        // anchor full delta
        assert_eq!(by_idx.get(&0), Some(&[0.0, 2.0, 0.0]));
        // half-radius vertex: weight = falloff(0.5) = (1-0.25)^2 = 0.5625 → dy = 1.125
        let mid = by_idx.get(&1).expect("half-radius vertex affected");
        assert!(
            (mid[1] - 1.125).abs() < 1e-4,
            "expected dy 1.125, got {}",
            mid[1]
        );
        assert_eq!(mid[0], 0.5, "x unchanged");
        // edge and far vertices not moved
        assert!(!by_idx.contains_key(&2), "edge vertex (weight 0) excluded");
        assert!(!by_idx.contains_key(&3), "far vertex excluded");
    }

    #[test]
    fn bbox_diagonal_matches_known_box() {
        let positions = vec![[0.0, 0.0, 0.0], [3.0, 4.0, 0.0]];
        assert!((bbox_diagonal(&positions) - 5.0).abs() < 1e-5);
        assert_eq!(bbox_diagonal(&[]), 0.0);
    }

    #[test]
    fn transform_region_scales_about_center_with_taper() {
        // anchor cluster: center vertex + one mid-radius + one outside.
        let positions = vec![
            [0.0, 0.0, 0.0], // at center → full weight
            [0.5, 0.0, 0.0], // mid radius
            [5.0, 0.0, 0.0], // outside → untouched
        ];
        // Scale x2 on X about the center, no translation, radius 1.
        let moves = transform_region(
            &positions,
            [0.0, 0.0, 0.0],
            1.0,
            [0.0, 0.0, 0.0],
            [2.0, 1.0, 1.0],
        );
        let by_idx: std::collections::HashMap<u32, [f32; 3]> = moves.into_iter().collect();
        // center vertex: d=0 → target=center → stays at 0 (scaling a point at center is identity)
        assert_eq!(by_idx.get(&0), Some(&[0.0, 0.0, 0.0]));
        // mid vertex at x=0.5: target = 0 + 0.5*2 = 1.0; weight falloff(0.5)=0.5625
        // new_x = 0.5 + 0.5625*(1.0-0.5) = 0.5 + 0.28125 = 0.78125
        let mid = by_idx.get(&1).expect("mid vertex affected");
        assert!((mid[0] - 0.78125).abs() < 1e-4, "got {}", mid[0]);
        // outside vertex untouched
        assert!(!by_idx.contains_key(&2));
    }

    #[test]
    fn transform_region_translates_region() {
        let positions = vec![[0.0, 0.0, 0.0], [0.3, 0.0, 0.0]];
        // Pure translation +Y by 1, radius 1, scale identity.
        let moves = transform_region(
            &positions,
            [0.0, 0.0, 0.0],
            1.0,
            [0.0, 1.0, 0.0],
            [1.0, 1.0, 1.0],
        );
        let by_idx: std::collections::HashMap<u32, [f32; 3]> = moves.into_iter().collect();
        // center moves full +1 in Y
        assert!((by_idx.get(&0).unwrap()[1] - 1.0).abs() < 1e-4);
        // nearby moves partially
        let near = by_idx.get(&1).unwrap();
        assert!(near[1] > 0.0 && near[1] < 1.0, "tapered translation");
    }

    #[test]
    fn transform_region_zero_radius_noop() {
        let positions = vec![[0.0, 0.0, 0.0]];
        assert!(transform_region(&positions, [0.0; 3], 0.0, [1.0; 3], [2.0; 3]).is_empty());
    }

    // ── Chunk 5 — Editable mesh state ────────────────────────────────────────

    #[test]
    fn editable_mesh_move_vertex_updates_position_and_round_trips_clone() {
        let mut mesh = EditableMesh::default();
        mesh.set_geometry(
            vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]],
            vec![0, 1, 2],
        );
        mesh.selected_vertex = Some(1);

        // A clone is the unit of undo state — it must capture positions + selection.
        let snapshot = mesh.clone();

        assert!(mesh.move_vertex(1, [5.0, 6.0, 7.0]));
        assert_eq!(mesh.positions[1], [5.0, 6.0, 7.0]);

        // Restoring the clone brings back the prior position and selection.
        mesh = snapshot;
        assert_eq!(mesh.positions[1], [1.0, 0.0, 0.0]);
        assert_eq!(mesh.selected_vertex, Some(1));
    }

    #[test]
    fn editable_mesh_move_vertex_out_of_range_is_noop() {
        let mut mesh = EditableMesh::default();
        mesh.set_geometry(vec![[0.0, 0.0, 0.0]], vec![0]);
        assert!(!mesh.move_vertex(5, [1.0, 1.0, 1.0]));
        assert_eq!(mesh.positions[0], [0.0, 0.0, 0.0]);
    }

    #[test]
    fn editable_mesh_set_geometry_clears_selection() {
        let mut mesh = EditableMesh::default();
        mesh.set_geometry(vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0]], vec![0, 1]);
        mesh.selected_vertex = Some(1);

        // Loading a new mesh must drop the stale selection.
        mesh.set_geometry(vec![[2.0, 2.0, 2.0]], vec![0]);
        assert_eq!(mesh.selected_vertex, None);
        assert_eq!(mesh.positions.len(), 1);
    }

    // ── Chunk 3 — View-plane drag ────────────────────────────────────────────

    fn camera() -> (Mat4, Mat4) {
        let view = Mat4::look_at_rh(Vec3::new(0.0, 0.0, 5.0), Vec3::ZERO, Vec3::Y);
        let proj = Mat4::perspective_rh(60f32.to_radians(), 800.0 / 600.0, 0.1, 100.0);
        let view_proj = proj * view;
        (view_proj, view_proj.inverse())
    }

    #[test]
    fn drag_zero_screen_delta_yields_zero_world_delta() {
        let (vp, vp_inv) = camera();
        let cursor = [400.0, 300.0];
        let delta = drag_delta_world(cursor, cursor, [0.0, 0.0, 0.0], vp, vp_inv, [800.0, 600.0]);
        let mag = (delta[0].powi(2) + delta[1].powi(2) + delta[2].powi(2)).sqrt();
        assert!(
            mag < 1e-4,
            "zero cursor delta must give zero world delta, got {delta:?}"
        );
    }

    #[test]
    fn drag_horizontal_cursor_moves_anchor_along_positive_x() {
        // Camera looks down -Z toward origin. Anchor at origin. Moving cursor
        // right in screen space should move the anchor in +X world space (the
        // camera's right vector).
        let (vp, vp_inv) = camera();
        let delta = drag_delta_world(
            [400.0, 300.0],
            [500.0, 300.0],
            [0.0, 0.0, 0.0],
            vp,
            vp_inv,
            [800.0, 600.0],
        );
        assert!(delta[0] > 0.1, "expected positive X drag, got {delta:?}");
        assert!(delta[1].abs() < 1e-3, "expected no Y drag, got {delta:?}");
        assert!(delta[2].abs() < 1e-3, "expected no Z drag, got {delta:?}");
    }

    #[test]
    fn drag_world_magnitude_grows_with_anchor_depth() {
        // Same cursor delta; deeper anchor → larger world displacement
        // (a perspective fundamental).
        let (vp, vp_inv) = camera();
        let cursor_start = [400.0, 300.0];
        let cursor_now = [500.0, 300.0];
        let near = drag_delta_world(
            cursor_start,
            cursor_now,
            [0.0, 0.0, 0.0], // depth = 5 from camera
            vp,
            vp_inv,
            [800.0, 600.0],
        );
        let far = drag_delta_world(
            cursor_start,
            cursor_now,
            [0.0, 0.0, -5.0], // depth = 10 from camera
            vp,
            vp_inv,
            [800.0, 600.0],
        );
        assert!(
            far[0] > near[0] * 1.5,
            "farther anchor must produce significantly larger world delta: near={:?}, far={:?}",
            near,
            far
        );
    }

    // ── Chunk 1 — Screen-space projection (continued) ────────────────────────

    #[test]
    fn project_point_in_front_but_off_screen_returns_some_out_of_range() {
        // Same camera; pick a point that's in front but far to the side so it
        // lies outside the [0, viewport.x] range in screen space.
        let view = Mat4::look_at_rh(Vec3::new(0.0, 0.0, 5.0), Vec3::ZERO, Vec3::Y);
        let proj = Mat4::perspective_rh(60f32.to_radians(), 1.0, 0.1, 100.0);
        let view_proj = proj * view;
        let viewport = [800.0, 600.0];
        let result = project_to_screen([50.0, 0.0, 0.0], view_proj, viewport)
            .expect("point in front of the camera should project");
        assert!(
            result[0] < 0.0 || result[0] > viewport[0],
            "off-screen point should land outside the horizontal viewport, got x={}",
            result[0]
        );
    }

    #[test]
    fn part_placement_accumulates_and_reports_euler_degrees() {
        let rx = animation::part_clip::euler_degrees_to_quat(glam::Vec3::new(90.0, 0.0, 0.0));
        let placed = PartPlacement::default().then(rx, 0.5);
        let e = placed.euler_degrees();
        assert!(
            (e[0] - 90.0).abs() < 1e-3 && e[1].abs() < 1e-3 && e[2].abs() < 1e-3,
            "{e:?}"
        );
        assert_eq!(placed.scale, 0.5);
        let back = placed.then(rx.inverse(), 2.0);
        assert!(back.is_identity());
        let yaw = animation::part_clip::euler_degrees_to_quat(glam::Vec3::new(10.0, 30.0, -20.0));
        let e = PartPlacement::default().then(yaw, 1.0).euler_degrees();
        assert!(
            (e[0] - 10.0).abs() < 1e-3 && (e[1] - 30.0).abs() < 1e-3 && (e[2] + 20.0).abs() < 1e-3,
            "{e:?}"
        );
    }

    #[test]
    fn set_geometry_clears_normals_and_placements() {
        let mut mesh = EditableMesh::default();
        mesh.set_geometry(vec![[0.0; 3]; 2], vec![0, 1, 0]);
        mesh.set_normals(vec![[0.0, 1.0, 0.0]; 3]);
        assert!(mesh.normals.is_empty(), "wrong length ignored");
        mesh.set_normals(vec![[0.0, 1.0, 0.0]; 2]);
        mesh.part_placements
            .insert("a".into(), PartPlacement::default());
        mesh.set_geometry(vec![[0.0; 3]; 2], vec![0, 1, 0]);
        assert!(mesh.normals.is_empty() && mesh.part_placements.is_empty());
    }
}
