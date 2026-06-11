//! AI mesh generation from a recognised model structure.
//!
//! The in-app LLM is poor at emitting hundreds of consistent raw vertices, but
//! good at *placing* a few shaped primitives ("an ellipsoid here for the body,
//! a cone there for the beak"). So generation works in two steps:
//!   1. The AI returns a small list of [`Primitive`]s, one (or a few) per
//!      recognised part, positioned at that part's bounding box.
//!   2. The app tessellates each primitive into triangles and merges them into
//!      one editable mesh ([`assemble`]).
//!
//! The merged geometry then flows through the same editable-mesh + GPU path as
//! an imported model, so the user can drag-refine it and the AI can adjust the
//! primitives iteratively.

use serde::Deserialize;

use crate::ai_contract::CharacterType;
use crate::mesh_parts::VisualPart;

// ── Primitive types ───────────────────────────────────────────────────────────

/// A parametric shape the AI can place. `size` is half-extents (radii) on each
/// axis, so an ellipsoid/box fills `center ± size`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shape {
    Box,
    Ellipsoid,
    Sphere,
    Cone,
    Cylinder,
}

impl Shape {
    fn from_str(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "box" | "cube" => Some(Self::Box),
            "ellipsoid" | "egg" => Some(Self::Ellipsoid),
            "sphere" | "ball" => Some(Self::Sphere),
            "cone" => Some(Self::Cone),
            "cylinder" | "tube" => Some(Self::Cylinder),
            _ => None,
        }
    }
}

/// One placed primitive. `axis` is the long axis for cone/cylinder ("x"/"y"/"z").
#[derive(Debug, Clone, PartialEq)]
pub struct Primitive {
    pub shape: Shape,
    pub part: String,
    pub center: [f32; 3],
    pub size: [f32; 3],
    pub axis: Axis,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Axis {
    X,
    #[default]
    Y,
    Z,
}

impl Axis {
    fn from_str(s: &str) -> Axis {
        match s.trim().to_ascii_lowercase().as_str() {
            "x" => Axis::X,
            "z" => Axis::Z,
            _ => Axis::Y,
        }
    }
}

/// Assembled generated geometry: triangle soup ready for the editable mesh.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct GeneratedMesh {
    pub positions: Vec<[f32; 3]>,
    pub indices: Vec<u32>,
}

// ── Tessellation ──────────────────────────────────────────────────────────────

/// Latitude/longitude bands for sphere-like shapes. Low-poly on purpose — the
/// user refines by dragging, and the AI iterates on the primitive, not the verts.
const RINGS: usize = 8;
const SEGMENTS: usize = 12;

/// Tessellate a single primitive into `(positions, indices)` in world space.
pub fn tessellate(p: &Primitive) -> GeneratedMesh {
    match p.shape {
        Shape::Box => box_mesh(p.center, p.size),
        Shape::Sphere => ellipsoid_mesh(p.center, [p.size[0]; 3]),
        Shape::Ellipsoid => ellipsoid_mesh(p.center, p.size),
        Shape::Cone => cone_mesh(p.center, p.size, p.axis, true),
        Shape::Cylinder => cone_mesh(p.center, p.size, p.axis, false),
    }
}

fn box_mesh(c: [f32; 3], h: [f32; 3]) -> GeneratedMesh {
    // 8 corners, 12 triangles. Shared corners (flat shading not needed — this is
    // editable geometry, not a final render asset).
    let mut positions = Vec::with_capacity(8);
    for &sz in &[-1.0_f32, 1.0] {
        for &sy in &[-1.0_f32, 1.0] {
            for &sx in &[-1.0_f32, 1.0] {
                positions.push([c[0] + sx * h[0], c[1] + sy * h[1], c[2] + sz * h[2]]);
            }
        }
    }
    // Indices for the 6 faces (two triangles each). Corner bit layout: x=1, y=2, z=4.
    #[rustfmt::skip]
    let indices = vec![
        0,1,3, 0,3,2, // -z
        4,6,7, 4,7,5, // +z
        0,4,5, 0,5,1, // -y
        2,3,7, 2,7,6, // +y
        0,2,6, 0,6,4, // -x
        1,5,7, 1,7,3, // +x
    ];
    GeneratedMesh { positions, indices }
}

fn ellipsoid_mesh(c: [f32; 3], r: [f32; 3]) -> GeneratedMesh {
    let mut positions = Vec::new();
    // Rings from south (-Y) to north (+Y).
    for ring in 0..=RINGS {
        let v = ring as f32 / RINGS as f32; // 0..1
        let phi = v * std::f32::consts::PI; // 0..pi
        let y = -phi.cos(); // -1..1
        let r_ring = phi.sin();
        for seg in 0..=SEGMENTS {
            let u = seg as f32 / SEGMENTS as f32;
            let theta = u * std::f32::consts::TAU;
            let x = r_ring * theta.cos();
            let z = r_ring * theta.sin();
            positions.push([c[0] + x * r[0], c[1] + y * r[1], c[2] + z * r[2]]);
        }
    }
    let stride = SEGMENTS + 1;
    let mut indices = Vec::new();
    for ring in 0..RINGS {
        for seg in 0..SEGMENTS {
            let a = (ring * stride + seg) as u32;
            let b = (ring * stride + seg + 1) as u32;
            let c2 = ((ring + 1) * stride + seg) as u32;
            let d = ((ring + 1) * stride + seg + 1) as u32;
            // CCW from outside → outward normals (correct lighting / front faces).
            indices.extend_from_slice(&[a, c2, b, b, c2, d]);
        }
    }
    GeneratedMesh { positions, indices }
}

/// Cone (apex) or cylinder (flat top) along `axis`. `size` half-extents: the
/// long axis uses its half-extent as half-length, the other two as base radii.
fn cone_mesh(c: [f32; 3], size: [f32; 3], axis: Axis, cone: bool) -> GeneratedMesh {
    let (long, r0, r1) = match axis {
        Axis::X => (0, 1, 2),
        Axis::Y => (1, 0, 2),
        Axis::Z => (2, 0, 1),
    };
    let half = size[long];
    let mut positions = Vec::new();
    // Place a point given (along [-half..half], ring radius scale, angle).
    let pt = |along: f32, ra: f32, ang: f32| {
        let mut o = [0.0_f32; 3];
        o[long] = along;
        o[r0] = ang.cos() * size[r0] * ra;
        o[r1] = ang.sin() * size[r1] * ra;
        [c[0] + o[0], c[1] + o[1], c[2] + o[2]]
    };
    // base ring at -half (full radius)
    let base_center_idx = 0u32;
    positions.push(pt(-half, 0.0, 0.0)); // base center
    for seg in 0..SEGMENTS {
        let ang = seg as f32 / SEGMENTS as f32 * std::f32::consts::TAU;
        positions.push(pt(-half, 1.0, ang));
    }
    let base_ring_start = 1u32;
    let mut indices = Vec::new();
    // base cap
    for seg in 0..SEGMENTS as u32 {
        let a = base_ring_start + seg;
        let b = base_ring_start + (seg + 1) % SEGMENTS as u32;
        indices.extend_from_slice(&[base_center_idx, b, a]);
    }
    if cone {
        let apex_idx = positions.len() as u32;
        positions.push(pt(half, 0.0, 0.0));
        for seg in 0..SEGMENTS as u32 {
            let a = base_ring_start + seg;
            let b = base_ring_start + (seg + 1) % SEGMENTS as u32;
            indices.extend_from_slice(&[a, b, apex_idx]);
        }
    } else {
        // cylinder: top ring + top cap + side quads
        let top_center_idx = positions.len() as u32;
        positions.push(pt(half, 0.0, 0.0));
        let top_ring_start = positions.len() as u32;
        for seg in 0..SEGMENTS {
            let ang = seg as f32 / SEGMENTS as f32 * std::f32::consts::TAU;
            positions.push(pt(half, 1.0, ang));
        }
        for seg in 0..SEGMENTS as u32 {
            let a = top_ring_start + seg;
            let b = top_ring_start + (seg + 1) % SEGMENTS as u32;
            indices.extend_from_slice(&[top_center_idx, a, b]);
            // side
            let ba = base_ring_start + seg;
            let bb = base_ring_start + (seg + 1) % SEGMENTS as u32;
            indices.extend_from_slice(&[ba, bb, a, bb, b, a]);
        }
    }
    GeneratedMesh { positions, indices }
}

// ── Assembly ──────────────────────────────────────────────────────────────────

/// Tessellate every primitive and merge into one mesh, offsetting indices.
pub fn assemble(primitives: &[Primitive]) -> GeneratedMesh {
    let mut out = GeneratedMesh::default();
    for p in primitives {
        let part = tessellate(p);
        let base = out.positions.len() as u32;
        out.positions.extend(part.positions);
        out.indices.extend(part.indices.iter().map(|i| i + base));
    }
    out
}

/// Smooth per-vertex normals from accumulated face normals. Returned vector is
/// parallel to `positions`; degenerate/zero normals fall back to +Y.
pub fn compute_normals(positions: &[[f32; 3]], indices: &[u32]) -> Vec<[f32; 3]> {
    let mut normals = vec![[0.0_f32; 3]; positions.len()];
    for tri in indices.chunks_exact(3) {
        let (a, b, c) = (tri[0] as usize, tri[1] as usize, tri[2] as usize);
        let (pa, pb, pc) = (positions[a], positions[b], positions[c]);
        let u = [pb[0] - pa[0], pb[1] - pa[1], pb[2] - pa[2]];
        let v = [pc[0] - pa[0], pc[1] - pa[1], pc[2] - pa[2]];
        let n = [
            u[1] * v[2] - u[2] * v[1],
            u[2] * v[0] - u[0] * v[2],
            u[0] * v[1] - u[1] * v[0],
        ];
        for &idx in &[a, b, c] {
            for (slot, &delta) in normals[idx].iter_mut().zip(n.iter()) {
                *slot += delta;
            }
        }
    }
    for n in &mut normals {
        let len = (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt();
        if len > 1e-6 {
            n[0] /= len;
            n[1] /= len;
            n[2] /= len;
        } else {
            *n = [0.0, 1.0, 0.0];
        }
    }
    normals
}

// ── Parsing the AI's primitive list ───────────────────────────────────────────

#[derive(Debug, Deserialize)]
struct RawPrimitive {
    shape: String,
    #[serde(default)]
    part: String,
    center: [f32; 3],
    /// Either `size` (half-extents [x,y,z]) or `radius` (uniform) is accepted.
    #[serde(default)]
    size: Option<[f32; 3]>,
    #[serde(default)]
    radius: Option<f32>,
    #[serde(default)]
    axis: Option<String>,
}

#[derive(Debug, Deserialize)]
struct RawGenResponse {
    #[serde(default)]
    primitives: Vec<RawPrimitive>,
}

/// Parse the AI's JSON into validated primitives. Accepts either a bare
/// `{"primitives":[...]}` object or that object embedded anywhere in the text
/// (the model often wraps it in prose / fences). Rejects unknown shapes,
/// non-finite numbers, and non-positive sizes.
pub fn parse_primitives(raw_text: &str) -> Result<Vec<Primitive>, String> {
    let json = extract_json_object(raw_text)
        .ok_or_else(|| "no JSON object found in AI response".to_string())?;
    let parsed: RawGenResponse =
        serde_json::from_str(&json).map_err(|e| format!("primitive JSON parse error: {e}"))?;
    if parsed.primitives.is_empty() {
        return Err("AI returned no primitives".to_string());
    }

    let mut out = Vec::with_capacity(parsed.primitives.len());
    for (i, rp) in parsed.primitives.iter().enumerate() {
        let shape = Shape::from_str(&rp.shape)
            .ok_or_else(|| format!("primitive {i}: unknown shape {:?}", rp.shape))?;
        let size = match (rp.size, rp.radius) {
            (Some(s), _) => s,
            (None, Some(r)) => [r, r, r],
            (None, None) => return Err(format!("primitive {i}: missing size/radius")),
        };
        if !rp.center.iter().all(|v| v.is_finite()) || !size.iter().all(|v| v.is_finite()) {
            return Err(format!("primitive {i}: non-finite numbers"));
        }
        if size.iter().any(|&v| v <= 0.0) {
            return Err(format!("primitive {i}: size must be positive"));
        }
        out.push(Primitive {
            shape,
            part: if rp.part.is_empty() {
                format!("part_{i}")
            } else {
                rp.part.clone()
            },
            center: rp.center,
            size,
            axis: rp.axis.as_deref().map(Axis::from_str).unwrap_or_default(),
        });
    }
    Ok(out)
}

/// Find the outermost `{...}` span in `text` (handles prose / code fences).
fn extract_json_object(text: &str) -> Option<String> {
    let start = text.find('{')?;
    let end = text.rfind('}')?;
    if start < end {
        Some(text[start..=end].to_string())
    } else {
        None
    }
}

// ── Prompt assembly ───────────────────────────────────────────────────────────

/// Build the generation prompt: tell the model what the loaded object is and
/// where its parts sit, and ask for a primitive list it can place.
pub fn build_generation_prompt(
    character: CharacterType,
    asset_name: &str,
    parts: &[VisualPart],
) -> String {
    let mut out = String::with_capacity(1200);
    out.push_str(&format!(
        "Generate a low-poly 3D mesh approximating this object by placing simple \
         primitives at its recognised parts.\n\n\
         Object: \"{asset_name}\" — recognised as: {}\n",
        character.label()
    ));

    if parts.is_empty() {
        out.push_str(
            "\nNo part regions were detected. Use your knowledge of this object's \
             typical anatomy to place primitives in a sensible 1x1x1-ish layout.\n",
        );
    } else {
        out.push_str("\nDetected parts (axis-aligned bounding boxes, model space):\n");
        for p in parts {
            let c = [
                (p.bbox_min[0] + p.bbox_max[0]) * 0.5,
                (p.bbox_min[1] + p.bbox_max[1]) * 0.5,
                (p.bbox_min[2] + p.bbox_max[2]) * 0.5,
            ];
            let half = [
                (p.bbox_max[0] - p.bbox_min[0]) * 0.5,
                (p.bbox_max[1] - p.bbox_min[1]) * 0.5,
                (p.bbox_max[2] - p.bbox_min[2]) * 0.5,
            ];
            out.push_str(&format!(
                "  {:<8} {:<7} center ({:.1}, {:.1}, {:.1})  half-size ({:.1}, {:.1}, {:.1})\n",
                p.role, p.color, c[0], c[1], c[2], half[0], half[1], half[2]
            ));
        }
    }

    out.push_str(
        "\nReturn ONLY a JSON object (no prose) of this exact shape:\n\
         {\n  \"primitives\": [\n    \
           {\"shape\":\"ellipsoid\",\"part\":\"BODY\",\"center\":[x,y,z],\"size\":[sx,sy,sz]},\n    \
           {\"shape\":\"cone\",\"part\":\"BEAK\",\"center\":[x,y,z],\"size\":[sx,sy,sz],\"axis\":\"x\"},\n    \
           {\"shape\":\"sphere\",\"part\":\"EYE\",\"center\":[x,y,z],\"radius\":r}\n  ]\n}\n\
         Rules:\n\
         - shape: one of box | ellipsoid | sphere | cone | cylinder.\n\
         - size is HALF-EXTENTS on each axis; use the detected half-sizes as a guide.\n\
         - axis (\"x\"/\"y\"/\"z\") is the long axis for cone/cylinder.\n\
         - One primitive per part is usually enough; add a few for symmetry (e.g. two eyes).\n\
         - Place primitives at the detected centers so the result overlays the object.\n",
    );
    out
}

// ── Tests ─────────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    fn prim(shape: Shape) -> Primitive {
        Primitive {
            shape,
            part: "TEST".to_string(),
            center: [0.0, 0.0, 0.0],
            size: [1.0, 1.0, 1.0],
            axis: Axis::Y,
        }
    }

    fn assert_valid_mesh(m: &GeneratedMesh) {
        assert!(!m.positions.is_empty(), "mesh has vertices");
        assert!(!m.indices.is_empty(), "mesh has triangles");
        assert!(
            m.indices.len().is_multiple_of(3),
            "indices form whole triangles"
        );
        let n = m.positions.len() as u32;
        assert!(m.indices.iter().all(|&i| i < n), "indices in range");
        assert!(
            m.positions.iter().flatten().all(|c| c.is_finite()),
            "coords finite"
        );
    }

    #[test]
    fn box_tessellates_to_8_verts_12_tris() {
        let m = tessellate(&prim(Shape::Box));
        assert_eq!(m.positions.len(), 8);
        assert_eq!(m.indices.len(), 36); // 12 triangles
        assert_valid_mesh(&m);
    }

    #[test]
    fn ellipsoid_and_sphere_are_valid() {
        assert_valid_mesh(&tessellate(&prim(Shape::Ellipsoid)));
        assert_valid_mesh(&tessellate(&prim(Shape::Sphere)));
    }

    #[test]
    fn cone_and_cylinder_are_valid() {
        assert_valid_mesh(&tessellate(&prim(Shape::Cone)));
        assert_valid_mesh(&tessellate(&prim(Shape::Cylinder)));
    }

    #[test]
    fn box_is_centered_and_sized() {
        let mut p = prim(Shape::Box);
        p.center = [10.0, 20.0, 30.0];
        p.size = [1.0, 2.0, 3.0];
        let m = tessellate(&p);
        // All verts within center ± size.
        for v in &m.positions {
            assert!((v[0] - 10.0).abs() <= 1.0 + 1e-4);
            assert!((v[1] - 20.0).abs() <= 2.0 + 1e-4);
            assert!((v[2] - 30.0).abs() <= 3.0 + 1e-4);
        }
        // Bounding box should reach the extents.
        let max_x = m.positions.iter().map(|v| v[0]).fold(f32::MIN, f32::max);
        assert!((max_x - 11.0).abs() < 1e-4);
    }

    #[test]
    fn sphere_radius_respected() {
        let mut p = prim(Shape::Sphere);
        p.size = [5.0, 5.0, 5.0];
        let m = tessellate(&p);
        // Every vertex is ~5 units from center.
        for v in &m.positions {
            let r = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
            assert!(r <= 5.0 + 1e-3, "within radius, got {r}");
        }
    }

    #[test]
    fn cone_apex_lies_on_long_axis() {
        let mut p = prim(Shape::Cone);
        p.axis = Axis::X;
        p.size = [3.0, 1.0, 1.0];
        let m = tessellate(&p);
        // The apex is the farthest +X vertex; its Y,Z should be ~0.
        let apex = m
            .positions
            .iter()
            .max_by(|a, b| a[0].partial_cmp(&b[0]).unwrap())
            .unwrap();
        assert!((apex[0] - 3.0).abs() < 1e-4);
        assert!(apex[1].abs() < 1e-4 && apex[2].abs() < 1e-4);
    }

    // ── Assembly ─────────────────────────────────────────────────────────────

    #[test]
    fn assemble_merges_and_offsets_indices() {
        let a = prim(Shape::Box); // 8 verts, 36 idx
        let b = prim(Shape::Box);
        let merged = assemble(&[a, b]);
        assert_eq!(merged.positions.len(), 16);
        assert_eq!(merged.indices.len(), 72);
        // Second box's indices must reference the second vertex block.
        assert!(merged.indices.iter().any(|&i| i >= 8), "offset applied");
        assert_valid_mesh(&merged);
    }

    #[test]
    fn assemble_empty_is_empty() {
        let m = assemble(&[]);
        assert!(m.positions.is_empty() && m.indices.is_empty());
    }

    // ── Parsing ──────────────────────────────────────────────────────────────

    #[test]
    fn parse_well_formed_primitives() {
        let json = r#"{
          "primitives": [
            {"shape":"ellipsoid","part":"BODY","center":[0,0,0],"size":[1,1,1]},
            {"shape":"cone","part":"BEAK","center":[2,0,0],"size":[1,0.5,0.5],"axis":"x"},
            {"shape":"sphere","part":"EYE","center":[1,1,0],"radius":0.3}
          ]
        }"#;
        let prims = parse_primitives(json).unwrap();
        assert_eq!(prims.len(), 3);
        assert_eq!(prims[0].shape, Shape::Ellipsoid);
        assert_eq!(prims[1].shape, Shape::Cone);
        assert_eq!(prims[1].axis, Axis::X);
        // radius expands to uniform size.
        assert_eq!(prims[2].size, [0.3, 0.3, 0.3]);
    }

    #[test]
    fn parse_extracts_json_from_prose_and_fences() {
        let body = "Sure! Here you go:\n```json\n{\"primitives\":[{\"shape\":\"box\",\"center\":[0,0,0],\"size\":[1,1,1]}]}\n```\nEnjoy.";
        let prims = parse_primitives(body).unwrap();
        assert_eq!(prims.len(), 1);
        assert_eq!(prims[0].shape, Shape::Box);
    }

    #[test]
    fn parse_rejects_unknown_shape() {
        let json = r#"{"primitives":[{"shape":"torus","center":[0,0,0],"size":[1,1,1]}]}"#;
        assert!(parse_primitives(json).is_err());
    }

    #[test]
    fn parse_rejects_nonpositive_and_nonfinite() {
        let zero = r#"{"primitives":[{"shape":"box","center":[0,0,0],"size":[0,1,1]}]}"#;
        assert!(parse_primitives(zero).is_err());
        let nan = r#"{"primitives":[{"shape":"box","center":[0,0,0],"size":[1,1,1e999]}]}"#;
        // 1e999 parses to inf in serde_json → rejected as non-finite.
        assert!(parse_primitives(nan).is_err());
    }

    #[test]
    fn parse_rejects_empty_and_garbage() {
        assert!(parse_primitives("not json at all").is_err());
        assert!(parse_primitives(r#"{"primitives":[]}"#).is_err());
    }

    // ── Prompt ───────────────────────────────────────────────────────────────

    fn duck_parts() -> Vec<VisualPart> {
        vec![
            VisualPart {
                role: "BODY".to_string(),
                color: "yellow".to_string(),
                bbox_min: [-1.0, 0.0, -1.0],
                bbox_max: [1.0, 2.0, 1.0],
                vertex_count: 1686,
            },
            VisualPart {
                role: "BEAK".to_string(),
                color: "orange".to_string(),
                bbox_min: [0.8, 1.0, -0.2],
                bbox_max: [1.6, 1.4, 0.2],
                vertex_count: 513,
            },
        ]
    }

    #[test]
    fn prompt_names_object_parts_and_schema() {
        let prompt = build_generation_prompt(CharacterType::Bird, "Rubber Duck", &duck_parts());
        assert!(prompt.contains("Rubber Duck"));
        assert!(prompt.contains("bird"));
        assert!(prompt.contains("BODY") && prompt.contains("BEAK"));
        assert!(prompt.contains("\"primitives\""), "schema present");
        assert!(prompt.contains("ellipsoid") && prompt.contains("cone"));
    }

    #[test]
    fn prompt_handles_no_parts_gracefully() {
        let prompt = build_generation_prompt(CharacterType::Bird, "Mystery", &[]);
        assert!(prompt.contains("No part regions were detected"));
        assert!(prompt.contains("\"primitives\""));
    }

    #[test]
    fn normals_are_unit_length() {
        let m = tessellate(&prim(Shape::Sphere));
        let normals = compute_normals(&m.positions, &m.indices);
        assert_eq!(normals.len(), m.positions.len());
        for n in &normals {
            let len = (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt();
            assert!((len - 1.0).abs() < 1e-3, "unit length, got {len}");
        }
    }

    #[test]
    fn sphere_normals_point_outward_at_cardinal_extremes() {
        // Pole/seam verts are degenerate; check the unambiguous extreme verts on
        // each axis instead. For a sphere centred at origin, the outward normal
        // there should align with the position direction (dot > 0).
        let m = tessellate(&prim(Shape::Sphere));
        let normals = compute_normals(&m.positions, &m.indices);
        let extreme = |axis: usize, want_max: bool| {
            m.positions
                .iter()
                .enumerate()
                .max_by(|(_, a), (_, b)| {
                    let (va, vb) = if want_max {
                        (a[axis], b[axis])
                    } else {
                        (-a[axis], -b[axis])
                    };
                    va.partial_cmp(&vb).unwrap()
                })
                .map(|(i, _)| i)
                .unwrap()
        };
        for axis in 0..3 {
            for want_max in [true, false] {
                let i = extreme(axis, want_max);
                let (p, n) = (m.positions[i], normals[i]);
                let dot = p[0] * n[0] + p[1] * n[1] + p[2] * n[2];
                assert!(
                    dot > 0.0,
                    "extreme vertex on axis {axis} (max={want_max}) should face outward, dot={dot}"
                );
            }
        }
    }

    #[test]
    fn generated_mesh_from_parsed_primitives_is_valid() {
        // End-to-end: parse → assemble → valid geometry.
        let json = r#"{"primitives":[
            {"shape":"ellipsoid","center":[0,1,0],"size":[1,1,1]},
            {"shape":"cone","center":[1.2,1.2,0],"size":[0.5,0.3,0.3],"axis":"x"}
        ]}"#;
        let prims = parse_primitives(json).unwrap();
        let mesh = assemble(&prims);
        assert_valid_mesh(&mesh);
    }
}
