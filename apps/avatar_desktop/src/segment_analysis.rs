//! What the assistant needs to split a model into animatable parts:
//!
//! * [`analyze`]: candidate regions (colour clusters that are connected on
//!   the surface, labelled with a role such as `BEAK` when the character
//!   type says so), connected components, and extremities (tips far from
//!   the body along the surface: a beak tip, a tail, the top of the head).
//! * [`SegmentationAnalysis::region_map`]: the names `{"region": …}`
//!   selectors of `part.segment` resolve to (ids, roles, colours).
//! * [`SegmentationAnalysis::prompt_text`]: the analysis as prompt text.
//! * [`render_overlay`]: CPU renders of the model with the candidate
//!   regions (or the current parts, blended by their weights) colour-coded
//!   and labelled.
//! * [`SEGMENT_SCHEMA`] / [`SEGMENT_GUIDE`]: the exact command schema and
//!   the guidance text.
//!
//! All of these are plain functions of the model data (no `App`), so a tool
//! layer can expose them directly.

use animation::segment::{bounds, WeldedGraph};
use animation::{ModelPart, PartRig, RegionMap};
use glam::{Mat4, Vec3};
use image::{DynamicImage, RgbImage};

use crate::ai_contract::CharacterType;
use crate::mesh_parts::{label_region, vertex_buckets, ColorBucket, RegionCandidate};

/// The model data the analysis reads.
#[derive(Clone, Copy)]
pub struct ModelData<'a> {
    pub positions: &'a [[f32; 3]],
    pub indices: &'a [u32],
    /// Parallel to `positions` (may be empty: no colour regions then).
    pub uvs: &'a [[f32; 2]],
    pub texture: Option<&'a DynamicImage>,
    pub mesh_parts: &'a [ModelPart],
    pub rig: &'a PartRig,
    pub character: CharacterType,
}

/// A colour cluster that is connected on the surface.
#[derive(Debug, Clone, PartialEq)]
pub struct CandidateRegion {
    /// Unique id, `<colour>_<n>` (largest first per colour).
    pub id: String,
    /// Semantic role from the character type (`BEAK`, `EYE`, `BODY`…).
    pub role: Option<String>,
    pub color: String,
    /// Mesh part it lies in.
    pub part: String,
    pub vertices: Vec<u32>,
    pub center: Vec3,
    pub min: Vec3,
    pub max: Vec3,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ComponentInfo {
    pub part: String,
    pub index: usize,
    pub vertex_count: usize,
    pub center: Vec3,
    pub min: Vec3,
    pub max: Vec3,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Extremity {
    pub part: String,
    pub position: Vec3,
    /// Dominant direction from the part's centre, e.g. `+X`.
    pub direction: String,
    /// Candidate region the tip lies in, if any.
    pub region: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct SegmentationAnalysis {
    pub regions: Vec<CandidateRegion>,
    pub components: Vec<ComponentInfo>,
    pub extremities: Vec<Extremity>,
}

/// Regions smaller than this share of their part (or 4 vertices) are noise.
const MIN_REGION_SHARE: f32 = 0.004;
/// Extremities reported per mesh part.
const MAX_EXTREMITIES: usize = 6;

/// Analyse every unskinned mesh part of the model.
pub fn analyze(model: &ModelData<'_>) -> SegmentationAnalysis {
    let mut out = SegmentationAnalysis::default();
    let buckets: Option<Vec<ColorBucket>> = match model.texture {
        Some(texture) if model.uvs.len() == model.positions.len() => {
            Some(vertex_buckets(model.uvs, texture))
        }
        _ => None,
    };
    let mut per_colour_count: std::collections::BTreeMap<&'static str, usize> = Default::default();
    let mut regions: Vec<CandidateRegion> = Vec::new();
    for part in model.mesh_parts.iter().filter(|p| !p.skinned) {
        let range = part.vertex_range.start.min(model.positions.len())
            ..part.vertex_range.end.min(model.positions.len());
        if range.is_empty() {
            continue;
        }
        let graph = WeldedGraph::build(model.positions, model.indices, range.clone());
        let (_, comps) = graph.components();
        for (index, groups) in comps.iter().enumerate().take(12) {
            let pts: Vec<[f32; 3]> = groups
                .iter()
                .flat_map(|&g| graph.members[g as usize].iter())
                .map(|&v| model.positions[v as usize])
                .collect();
            if let Some((lo, hi)) = bounds(&pts) {
                out.components.push(ComponentInfo {
                    part: part.name.clone(),
                    index,
                    vertex_count: pts.len(),
                    center: (lo + hi) * 0.5,
                    min: lo,
                    max: hi,
                });
            }
        }

        // Colour regions: same-bucket groups connected by edges.
        if let Some(buckets) = buckets.as_ref() {
            let group_bucket: Vec<ColorBucket> = graph
                .members
                .iter()
                .map(|m| majority_bucket(m.iter().map(|&v| buckets[v as usize])))
                .collect();
            let mut seen = vec![false; graph.members.len()];
            let mut raw: Vec<(ColorBucket, Vec<u32>)> = Vec::new();
            for seed in 0..graph.members.len() {
                if seen[seed] {
                    continue;
                }
                let bucket = group_bucket[seed];
                let mut stack = vec![seed as u32];
                seen[seed] = true;
                let mut vertices = Vec::new();
                while let Some(g) = stack.pop() {
                    vertices.extend(&graph.members[g as usize]);
                    for &(m, _) in &graph.edges[g as usize] {
                        if !seen[m as usize] && group_bucket[m as usize] == bucket {
                            seen[m as usize] = true;
                            stack.push(m);
                        }
                    }
                }
                raw.push((bucket, vertices));
            }
            let min_count = ((range.len() as f32 * MIN_REGION_SHARE).ceil() as usize).max(4);
            raw.retain(|(_, v)| v.len() >= min_count);
            raw.sort_by_key(|r| std::cmp::Reverse(r.1.len()));
            let (part_lo, part_hi) =
                bounds(&model.positions[range.clone()]).unwrap_or((Vec3::ZERO, Vec3::ZERO));
            for (rank, (bucket, mut vertices)) in raw.into_iter().enumerate() {
                vertices.sort_unstable();
                let pts: Vec<[f32; 3]> = vertices
                    .iter()
                    .map(|&v| model.positions[v as usize])
                    .collect();
                let (lo, hi) = bounds(&pts).unwrap_or((Vec3::ZERO, Vec3::ZERO));
                let candidate = RegionCandidate {
                    bucket,
                    count: vertices.len(),
                    bbox_min: lo.to_array(),
                    bbox_max: hi.to_array(),
                };
                let role = label_region(
                    &candidate,
                    part_lo.to_array(),
                    part_hi.to_array(),
                    model.character,
                    rank == 0,
                );
                let colour = bucket.label();
                let n = per_colour_count.entry(colour).or_default();
                *n += 1;
                regions.push(CandidateRegion {
                    id: format!("{colour}_{n}"),
                    role: (role != colour.to_uppercase()).then_some(role),
                    color: colour.to_string(),
                    part: part.name.clone(),
                    vertices,
                    center: (lo + hi) * 0.5,
                    min: lo,
                    max: hi,
                });
            }
        }

        // Extremities: farthest-point sampling along the surface from the
        // core of the largest component.
        if let Some(main) = comps.first() {
            let centroid = main
                .iter()
                .map(|&g| graph.position[g as usize])
                .sum::<Vec3>()
                / main.len().max(1) as f32;
            let core = main
                .iter()
                .copied()
                .min_by(|&a, &b| {
                    graph.position[a as usize]
                        .distance_squared(centroid)
                        .total_cmp(&graph.position[b as usize].distance_squared(centroid))
                })
                .unwrap_or(0);
            let from_core = graph.geodesic(&[core], f32::INFINITY);
            let reach = main
                .iter()
                .map(|&g| from_core[g as usize])
                .filter(|d| d.is_finite())
                .fold(0.0f32, f32::max);
            let (plo, phi) =
                bounds(&model.positions[range.clone()]).unwrap_or((Vec3::ZERO, Vec3::ZERO));
            let pcenter = (plo + phi) * 0.5;
            // Non-maximum suppression: walk the groups from the farthest
            // (along the surface) inwards; keep one that is far out, a
            // local maximum, and well away from the tips already kept.
            let mut order: Vec<u32> = main
                .iter()
                .copied()
                .filter(|&g| from_core[g as usize].is_finite())
                .collect();
            order.sort_by(|&a, &b| from_core[b as usize].total_cmp(&from_core[a as usize]));
            let mut chosen: Vec<u32> = Vec::new();
            let mut from_chosen = vec![f32::INFINITY; graph.members.len()];
            for g in order {
                if chosen.len() >= MAX_EXTREMITIES || from_core[g as usize] < 0.4 * reach {
                    break;
                }
                let d = from_core[g as usize];
                let local_max = graph.edges[g as usize]
                    .iter()
                    .all(|&(m, _)| from_core[m as usize] <= d + 1e-6);
                if !local_max || from_chosen[g as usize] < 0.3 * reach {
                    continue;
                }
                chosen.push(g);
                from_chosen = graph.geodesic(&chosen, 0.3 * reach);
            }
            for g in chosen {
                let position = graph.position[g as usize];
                let vertex = graph.members[g as usize][0];
                let region = regions
                    .iter()
                    .find(|r| r.part == part.name && r.vertices.binary_search(&vertex).is_ok())
                    .map(|r| r.id.clone());
                out.extremities.push(Extremity {
                    part: part.name.clone(),
                    position,
                    direction: direction_label(position - pcenter),
                    region,
                });
            }
        }
    }
    // A role names one region (the largest), except paired ones (eyes,
    // feet), so `{"region": "BEAK"}` can't pick up a stray orange tail tip.
    let mut seen_roles: Vec<String> = Vec::new();
    for r in regions.iter_mut() {
        if let Some(role) = r.role.clone() {
            let paired = matches!(role.as_str(), "EYE" | "FOOT");
            if !paired && seen_roles.contains(&role) {
                r.role = None;
            }
            seen_roles.push(role);
        }
    }
    out.regions = regions;
    out
}

fn majority_bucket(buckets: impl Iterator<Item = ColorBucket>) -> ColorBucket {
    let mut counts: Vec<(ColorBucket, usize)> = Vec::new();
    for b in buckets {
        match counts.iter_mut().find(|(c, _)| *c == b) {
            Some(entry) => entry.1 += 1,
            None => counts.push((b, 1)),
        }
    }
    counts
        .into_iter()
        .max_by_key(|(_, n)| *n)
        .map(|(b, _)| b)
        .unwrap_or(ColorBucket::Other)
}

fn direction_label(d: Vec3) -> String {
    let a = d.abs();
    let (axis, value) = if a.x >= a.y && a.x >= a.z {
        ("X", d.x)
    } else if a.y >= a.z {
        ("Y", d.y)
    } else {
        ("Z", d.z)
    };
    format!("{}{axis}", if value >= 0.0 { "+" } else { "-" })
}

impl SegmentationAnalysis {
    /// Names `{"region": …}` resolves to: every id, every role (the union
    /// of its regions, e.g. both eyes for `EYE`) and every colour name.
    pub fn region_map(&self) -> RegionMap {
        let mut map = RegionMap::default();
        for r in &self.regions {
            map.insert(&r.id, r.vertices.iter().copied());
            if let Some(role) = &r.role {
                map.insert(role, r.vertices.iter().copied());
            }
            map.insert(&r.color, r.vertices.iter().copied());
        }
        map
    }

    /// The analysis as prompt text (model space, 3 decimals).
    pub fn prompt_text(&self) -> String {
        let v = |a: Vec3| format!("({:.3}, {:.3}, {:.3})", a.x, a.y, a.z);
        let mut out = String::new();
        if self.regions.is_empty() {
            out.push_str("Candidate regions: none (the model has no colour texture to cluster).\n");
        } else {
            out.push_str(
                "Candidate regions (colour clusters connected on the surface; select with\n\
                 {\"region\": \"<id>\"}, or a ROLE / colour name for all of them):\n",
            );
            for r in &self.regions {
                out.push_str(&format!(
                    "  {:<10} {:<6} in {:<14} {:>5} verts  centre {}  box {} .. {}\n",
                    r.id,
                    r.role.as_deref().unwrap_or("-"),
                    r.part,
                    r.vertices.len(),
                    v(r.center),
                    v(r.min),
                    v(r.max)
                ));
            }
        }
        if !self.components.is_empty() {
            out.push_str(
                "Connected components (separate shells; select with {\"component\": {\"index\": k}}\n\
                 or {\"component\": {\"near\": [x, y, z]}}):\n",
            );
            for c in &self.components {
                out.push_str(&format!(
                    "  {:<14} #{:<2} {:>5} verts  centre {}  box {} .. {}\n",
                    c.part,
                    c.index,
                    c.vertex_count,
                    v(c.center),
                    v(c.min),
                    v(c.max)
                ));
            }
        }
        if !self.extremities.is_empty() {
            out.push_str(
                "Extremities (tips far from the body's core along the surface: beaks, tails,\n\
                 limbs, the top of a head):\n",
            );
            for e in &self.extremities {
                out.push_str(&format!(
                    "  {:<14} {}  toward {}{}\n",
                    e.part,
                    v(e.position),
                    e.direction,
                    e.region
                        .as_ref()
                        .map(|r| format!(", in {r}"))
                        .unwrap_or_default()
                ));
            }
        }
        out
    }

    /// Per-vertex colours for the region overlay (grey outside every
    /// region) and the labels to draw.
    /// `mvp` puts each label on the region's vertex nearest the camera.
    pub fn region_colors(
        &self,
        model: &ModelData<'_>,
        mvp: Option<Mat4>,
    ) -> (Vec<[u8; 3]>, Vec<renderer::overlay::OverlayLabel>) {
        let palette = renderer::overlay::distinct_colors(self.regions.len().max(1));
        let mut colors = vec![[150u8, 150, 150]; model.positions.len()];
        let mut labels = Vec::new();
        for (r, color) in self.regions.iter().zip(palette) {
            for &v in &r.vertices {
                if let Some(c) = colors.get_mut(v as usize) {
                    *c = color;
                }
            }
            labels.push(renderer::overlay::OverlayLabel {
                text: match &r.role {
                    Some(role) => format!("{} {role}", r.id),
                    None => r.id.clone(),
                },
                anchor: surface_anchor(model.positions, &r.vertices, r.center, mvp),
                color,
            });
        }
        (colors, labels)
    }
}

/// Where a label goes: the region vertex nearest the camera (`mvp`), else
/// the one nearest its centre, so labels sit on the visible surface.
fn surface_anchor(
    positions: &[[f32; 3]],
    vertices: &[u32],
    center: Vec3,
    mvp: Option<Mat4>,
) -> [f32; 3] {
    let points = vertices.iter().map(|&v| Vec3::from(positions[v as usize]));
    let best = match mvp {
        Some(m) => points.min_by(|a, b| {
            let depth = |p: &Vec3| {
                let c = m * p.extend(1.0);
                if c.w > 1e-6 {
                    c.z / c.w
                } else {
                    f32::INFINITY
                }
            };
            depth(a).total_cmp(&depth(b))
        }),
        None => points.min_by(|a, b| {
            a.distance_squared(center)
                .total_cmp(&b.distance_squared(center))
        }),
    };
    best.unwrap_or(center).to_array()
}

/// Per-vertex colours for the current parts (weights blend the colours, so
/// seams show their soft bands) and a label per part at its own vertices.
pub fn part_colors(
    model: &ModelData<'_>,
    mvp: Option<Mat4>,
) -> (Vec<[u8; 3]>, Vec<renderer::overlay::OverlayLabel>) {
    let parts = model.rig.parts(model.mesh_parts);
    let palette = renderer::overlay::distinct_colors(parts.len().max(1));
    let skin = model
        .rig
        .vertex_skin(model.mesh_parts, model.positions.len());
    let colors: Vec<[u8; 3]> = skin
        .iter()
        .map(|s| {
            let mut c = [0f32; 3];
            for k in 0..4 {
                let slot = s.joints[k] as usize;
                if s.weights[k] > 0.0 && slot >= 1 && slot <= palette.len() {
                    for (ch, value) in c.iter_mut().zip(palette[slot - 1]) {
                        *ch += value as f32 * s.weights[k];
                    }
                }
            }
            c.map(|v| v.round().clamp(0.0, 255.0) as u8)
        })
        .collect();
    let labels_of = model
        .rig
        .vertex_labels(model.mesh_parts, model.positions.len());
    let mut labels = Vec::new();
    for (i, part) in parts.iter().enumerate() {
        let own: Vec<u32> = labels_of
            .iter()
            .enumerate()
            .filter(|(_, &l)| l as usize == i + 1)
            .map(|(v, _)| v as u32)
            .collect();
        let pts: Vec<[f32; 3]> = own.iter().map(|&v| model.positions[v as usize]).collect();
        let Some((lo, hi)) = bounds(&pts) else {
            continue;
        };
        labels.push(renderer::overlay::OverlayLabel {
            text: part.name.clone(),
            anchor: surface_anchor(model.positions, &own, (lo + hi) * 0.5, mvp),
            color: palette[i % palette.len()],
        });
    }
    (colors, labels)
}

/// Render `colors` / `labels` on the model with `mvp` (model → clip).
pub fn render_overlay(
    model: &ModelData<'_>,
    colors: &[[u8; 3]],
    labels: &[renderer::overlay::OverlayLabel],
    mvp: Mat4,
    light_dir: Vec3,
    size: u32,
) -> RgbImage {
    renderer::overlay::render_overlay(
        model.positions,
        model.indices,
        colors,
        mvp,
        light_dir,
        size,
        size,
        [24, 24, 28],
        labels,
    )
}

/// `part.segment` JSON schema (exact; for the prompt and tool layers).
pub const SEGMENT_SCHEMA: &str = r##"{"type":"object","required":["part","into"],"additionalProperties":false,"properties":{"part":{"type":"string","description":"part to split (mesh part or earlier segment)"},"blendWidth":{"type":"number","minimum":0,"description":"model units each side of a seam over which weights fade; default 4% of the part's size"},"into":{"type":"array","minItems":1,"items":{"type":"object","required":["name","select"],"additionalProperties":false,"properties":{"name":{"type":"string","pattern":"^[A-Za-z0-9_-]{1,64}$"},"pivot":{"type":"array","items":{"type":"number"},"minItems":3,"maxItems":3,"description":"hinge point, model space; default the part's bbox centre"},"parent":{"type":["string","null"],"description":"part it rides on; omit = the split part; null = none"},"blendWidth":{"type":"number","minimum":0,"description":"this part's seam blend width, overriding the request's"},"select":{"$ref":"#/$defs/selection"}}}}},"$defs":{"selection":{"type":"object","additionalProperties":false,"properties":{"include":{"type":"array","items":{"$ref":"#/$defs/shape"},"description":"ANY of these (empty = every vertex)"},"require":{"type":"array","items":{"$ref":"#/$defs/shape"},"description":"ALL of these"},"exclude":{"type":"array","items":{"$ref":"#/$defs/shape"},"description":"NONE of these"}}},"shape":{"oneOf":[{"required":["region"],"properties":{"region":{"type":"string"}}},{"required":["box"],"properties":{"box":{"required":["min","max"],"properties":{"min":{"$ref":"#/$defs/v3"},"max":{"$ref":"#/$defs/v3"}}}}},{"required":["sphere"],"properties":{"sphere":{"required":["center","radius"],"properties":{"center":{"$ref":"#/$defs/v3"},"radius":{"type":"number","exclusiveMinimum":0}}}}},{"required":["halfSpace"],"properties":{"halfSpace":{"required":["point","normal"],"properties":{"point":{"$ref":"#/$defs/v3"},"normal":{"$ref":"#/$defs/v3"}},"description":"keeps dot(p - point, normal) >= 0"}}},{"required":["component"],"properties":{"component":{"oneOf":[{"required":["index"],"properties":{"index":{"type":"integer","minimum":0}}},{"required":["near"],"properties":{"near":{"$ref":"#/$defs/v3"}}}]}}},{"required":["nearest"],"properties":{"nearest":{"required":["point","others"],"properties":{"point":{"$ref":"#/$defs/v3"},"others":{"type":"array","minItems":1,"items":{"$ref":"#/$defs/v3"}}},"description":"closer to point than to every point in others"}}}]},"v3":{"type":"array","items":{"type":"number"},"minItems":3,"maxItems":3}}}"##;

/// `part.set_pivot` JSON schema.
pub const SET_PIVOT_SCHEMA: &str = r#"{"type":"object","required":["part","pivot"],"additionalProperties":false,"properties":{"part":{"type":"string"},"pivot":{"type":"array","items":{"type":"number"},"minItems":3,"maxItems":3}}}"#;

/// `part.merge` JSON schema.
pub const MERGE_SCHEMA: &str = r#"{"type":"object","required":["part"],"additionalProperties":false,"properties":{"part":{"type":"string"}}}"#;

/// How to split a model and animate only what the request needs.
pub const SEGMENT_GUIDE: &str = "\
── SPLITTING A MODEL INTO PARTS (part.segment) ─────────────────────────────
A model that is ONE mesh moves as one piece. To animate a beak, a head, a
wing or a tail on its own, first carve it out with part.segment, then animate
ONLY the new parts with animation.create_part_clip. Never bob or rotate the
whole model (part: null) for a request about one body part.
• Split only what the request needs (a quack needs the beak and maybe the
  head; not the wings or feet). Name parts by anatomy: head, upper_beak,
  lower_beak, left_wing, tail.
• Build selections from the analysis: a candidate region for the coloured
  piece (`{\"region\": \"BEAK\"}`), planes to cut it (`halfSpace`: lower beak
  = beak region BELOW a horizontal plane at the mouth line → exclude a
  halfSpace with normal [0, 1, 0] at the mouth height), spheres/boxes around
  a head, `nearest` to split left from right, `component` for separate shells.
  Read the coordinates from the region boxes and extremities; check them
  against the pictures (the colour-coded overlay shows every candidate).
• List the big part first and the details after it: later parts win shared
  vertices (head first, then upper_beak and lower_beak carved out of it).
• Parents: a part rides on its parent. Default parent = the part you split.
  Chain them like a skeleton: lower_beak → head → body.
• Pivots are hinges: put each one where the joint is — the lower beak's
  hinge at the BACK of the beak where it meets the head (the corner of the
  mouth), the head's pivot at the neck, a wing's at the shoulder. A pivot
  in the middle of a part makes it spin in place instead of hinging.
• Seams blend smoothly over blendWidth (default 4% of the part's size). Give
  each new part its own \"blendWidth\" where it matters: a SOFT seam where
  skin bends (a neck: 5-8% of the model's size) and a CRISP one between
  parts that must separate (the two halves of a beak: about 1%).
• Make sure a part takes ALL of its piece: a sphere around a head can miss
  the cheeks and chin; a plane at the neck (halfSpace) is often cleaner.
  The colour-coded parts picture after a split shows what each part got.
• In the SAME proposal, after part.segment, create the clip using the new
  part names. Typical quack (1 s, looping): lower_beak rotate about its hinge
  0° → 20-30° open → 0° → open → 0° (axis: the horizontal axis across the
  beak, perpendicular to the direction it points — if the beak points along
  +X the hinge axis is Z, along +Z it is X; check the sign from the pictures
  so the beak opens DOWNWARD), optionally a small head tilt (5-10°), body
  still. A rotate track may also give its own \"pivot\".
• To redo a split, part.merge the part (it folds back with its children)
  and segment again in the same proposal.
";

#[cfg(test)]
mod tests {
    use super::*;

    fn duck() -> (renderer::ParsedGlb, Vec<[f32; 3]>) {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../assets/processed/avatars/bodies/duck.glb");
        let parsed = renderer::parse_glb(&path).unwrap();
        let positions = parsed.vertices.iter().map(|v| v.pos).collect();
        (parsed, positions)
    }

    #[test]
    fn duck_analysis_finds_a_beak_region_and_tips() {
        let (parsed, positions) = duck();
        let uvs: Vec<[f32; 2]> = parsed.vertices.iter().map(|v| v.uv).collect();
        let rig = PartRig::default();
        let model = ModelData {
            positions: &positions,
            indices: &parsed.indices,
            uvs: &uvs,
            texture: parsed.base_color_image.as_ref(),
            mesh_parts: &parsed.parts,
            rig: &rig,
            character: CharacterType::Bird,
        };
        let analysis = analyze(&model);
        let beak = analysis
            .regions
            .iter()
            .find(|r| r.role.as_deref() == Some("BEAK"))
            .expect("a BEAK region");
        assert!(beak.vertices.len() > 20);
        assert!(!analysis.components.is_empty());
        assert!(!analysis.extremities.is_empty());
        let map = analysis.region_map();
        assert!(map.vertices("beak").unwrap().len() >= beak.vertices.len());
        assert!(map.vertices(&beak.id).is_some());
        let text = analysis.prompt_text();
        println!("{text}");
        assert!(
            text.contains("BEAK") && text.contains("Extremities"),
            "{text}"
        );
        // Overlays render and colour the beak.
        let (colors, labels) = analysis.region_colors(&model, None);
        assert!(labels.iter().any(|l| l.text.contains("BEAK")));
        let mvp = Mat4::orthographic_rh(-1.2, 1.2, -0.2, 2.0, -5.0, 5.0);
        let img = render_overlay(&model, &colors, &labels, mvp, Vec3::NEG_Z, 128);
        assert!(img.pixels().any(|p| p.0 != [24, 24, 28]));
        let (pc, pl) = part_colors(&model, None);
        assert_eq!(pc.len(), positions.len());
        assert_eq!(pl.len(), 1);
    }

    #[test]
    fn schemas_are_valid_json() {
        for s in [SEGMENT_SCHEMA, SET_PIVOT_SCHEMA, MERGE_SCHEMA] {
            serde_json::from_str::<serde_json::Value>(s).unwrap();
        }
    }
}
