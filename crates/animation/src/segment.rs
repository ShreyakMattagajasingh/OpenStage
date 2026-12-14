//! Segmentation: split a part of a loaded model into new, animatable parts.
//!
//! A static model's parts are its mesh nodes ([`ModelPart`]). Many models
//! (the rubber duck) are ONE mesh, so a "quack" could only bob the whole
//! duck. `part.segment` carves new parts out of an existing one by
//! *selecting vertices*: detected colour regions, boxes, spheres, planes,
//! connected components and nearest-to-point tests, combined with
//! include / require / exclude lists. Each new part gets a pivot (its hinge)
//! and a parent part it rides on.
//!
//! # Palette slots
//! Animatable ("rig") parts are the mesh parts in loader order, then the
//! segments in creation order. Rig part `i` uses skin palette slot `i + 1`
//! (slot 0 is the identity), see [`crate::part_palette_slot`]. Every vertex
//! has a dominant part ([`PartRig::labels`]) and up to four weighted
//! influences ([`PartRig::skin`]).
//!
//! # No tearing
//! * Vertices at the same position (UV / normal seams) are *welded*: they get
//!   one label and identical weights, so they can never split apart.
//! * Near a seam between two parts the weights fade over a blend width
//!   measured along the surface (geodesic distance over mesh edges, so a beak
//!   whose two halves are separate shells does not blend across the gap).
//!   A vertex `d` away from the neighbouring part gets raw weight
//!   `f(d / width)` for it (`f(0) = 1`, `f(1) = 0`, smooth) against `1` for
//!   its own part, normalised. On the seam both sides are close to 50/50, so
//!   a moving beak drags the surface smoothly instead of cracking.
//!
//! Everything here is pure (no GPU, no app state) so the app, the command
//! router's test runtimes and the AI tool layer compute identical results.

use std::cmp::Ordering;
use std::collections::{BTreeMap, BinaryHeap, HashMap};

use glam::Vec3;
use serde::{Deserialize, Deserializer, Serialize};
use thiserror::Error;

use crate::{part_palette_slot, ModelPart, MAX_BONES};

// ── Request (the `part.segment` payload) ─────────────────────────────────────

/// Split `part` into the new parts `into`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SegmentRequest {
    /// The part to split (a mesh part or an earlier segment). Its vertices
    /// that no new part selects stay with it.
    pub part: String,
    /// New parts, in order. When two select the same vertex, the LATER one
    /// gets it (list the big part first, then the details carved out of it).
    pub into: Vec<NewPartSpec>,
    /// Distance (model units) over which weights fade on each side of a
    /// seam. Omit for 4% of the split part's bounding-box diagonal; 0 gives
    /// hard edges (welded seams still never tear).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blend_width: Option<f32>,
}

/// One new part.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct NewPartSpec {
    /// Unique part name, by anatomy (`head`, `lower_beak`, `left_wing`).
    pub name: String,
    /// Which vertices of the split part it takes.
    pub select: Selection,
    /// Model-space point it rotates about (a hinge / joint). Omit for the
    /// centre of its bounding box.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pivot: Option<[f32; 3]>,
    /// The part it rides on. Omit for the split part; `null` for none.
    #[serde(
        default,
        deserialize_with = "double_option",
        skip_serializing_if = "Option::is_none"
    )]
    pub parent: Option<Option<String>>,
    /// This part's seam blend width (model units), overriding the
    /// request's: e.g. a soft neck seam and crisp beak halves in one split.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blend_width: Option<f32>,
}

fn double_option<'de, D: Deserializer<'de>>(d: D) -> Result<Option<Option<String>>, D::Error> {
    Option::<String>::deserialize(d).map(Some)
}

/// A vertex is selected when it matches ANY `include` shape (or `include`
/// is empty), ALL `require` shapes and NO `exclude` shape.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Selection {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub include: Vec<Shape>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub require: Vec<Shape>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub exclude: Vec<Shape>,
}

/// One vertex test. JSON: `{"region": "BEAK"}`, `{"box": {"min": [..],
/// "max": [..]}}`, `{"sphere": {"center": [..], "radius": r}}`,
/// `{"halfSpace": {"point": [..], "normal": [..]}}`,
/// `{"component": {"index": 0}}` or `{"component": {"near": [..]}}`,
/// `{"nearest": {"point": [..], "others": [[..], ..]}}`. All model space.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub enum Shape {
    /// A detected candidate region (colour region id or role, e.g. `BEAK`,
    /// `orange_1`; case-insensitive).
    Region(String),
    /// Inside an axis-aligned box (inclusive).
    Box { min: [f32; 3], max: [f32; 3] },
    /// Within `radius` of `center`.
    Sphere { center: [f32; 3], radius: f32 },
    /// On the side of the plane through `point` that `normal` points to
    /// (`dot(p - point, normal) >= 0`).
    #[serde(rename_all = "camelCase")]
    HalfSpace { point: [f32; 3], normal: [f32; 3] },
    /// A connected piece of the split part's mesh.
    Component(ComponentRef),
    /// Closer to `point` than to every point in `others` (Voronoi cell).
    Nearest {
        point: [f32; 3],
        others: Vec<[f32; 3]>,
    },
}

/// Which connected component: by index (largest first, as the analysis
/// lists them) or the one containing the vertex nearest a point.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub enum ComponentRef {
    Index(usize),
    Near([f32; 3]),
}

// ── Rig state ────────────────────────────────────────────────────────────────

/// A part carved out by `part.segment`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SegmentPart {
    pub name: String,
    /// The mesh part whose vertices it was carved from (the root of the
    /// chain, also when carved out of another segment).
    pub source: String,
    /// The part it rides on, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<String>,
    /// Model-space rotation pivot.
    pub pivot: [f32; 3],
    /// Blend width its seams use (model units).
    #[serde(default)]
    pub blend_width: f32,
}

/// Up to four palette-slot influences of one vertex (weights sum to 1).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct VertexSkin {
    pub joints: [u16; 4],
    pub weights: [f32; 4],
}

impl VertexSkin {
    pub const fn hard(slot: u16) -> Self {
        Self {
            joints: [slot, 0, 0, 0],
            weights: [1.0, 0.0, 0.0, 0.0],
        }
    }

    /// Slots as the GPU vertex wants them.
    pub fn joints_u32(&self) -> [u32; 4] {
        self.joints.map(u32::from)
    }
}

/// Segmentation, pivots and parents on top of the loader's mesh parts.
/// `Default` = the model as loaded (one rigid part per mesh node).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct PartRig {
    /// Carved parts, in palette order after the mesh parts.
    pub segments: Vec<SegmentPart>,
    /// Explicit pivots of mesh parts (`part.set_pivot`).
    pub mesh_pivots: BTreeMap<String, [f32; 3]>,
    /// Parents of mesh parts (from an imported rig).
    pub mesh_parents: BTreeMap<String, String>,
    /// Dominant palette slot per vertex; empty = each mesh part's own slot.
    pub labels: Vec<u16>,
    /// Weighted influences per vertex; empty = `hard(label)`.
    pub skin: Vec<VertexSkin>,
}

/// One animatable part as the rig sees it.
#[derive(Debug, Clone, PartialEq)]
pub struct RigPart {
    pub name: String,
    /// Index into the mesh parts for mesh parts, `None` for segments.
    pub mesh_part: Option<usize>,
    /// The mesh part the vertices live in (itself for mesh parts).
    pub source: String,
    pub parent: Option<String>,
    /// Explicit pivot (segments always have one).
    pub pivot: Option<[f32; 3]>,
    pub skinned: bool,
}

impl PartRig {
    pub fn is_default(&self) -> bool {
        self.segments.is_empty()
            && self.mesh_pivots.is_empty()
            && self.mesh_parents.is_empty()
            && self.labels.is_empty()
            && self.skin.is_empty()
    }

    /// True when vertices carry more than their mesh part's slot.
    pub fn is_segmented(&self) -> bool {
        !self.segments.is_empty()
    }

    /// Animatable parts in palette order (slot = index + 1).
    pub fn parts(&self, mesh_parts: &[ModelPart]) -> Vec<RigPart> {
        let mut out: Vec<RigPart> = mesh_parts
            .iter()
            .enumerate()
            .map(|(i, p)| RigPart {
                name: p.name.clone(),
                mesh_part: Some(i),
                source: p.name.clone(),
                parent: self.mesh_parents.get(&p.name).cloned(),
                pivot: self.mesh_pivots.get(&p.name).copied(),
                skinned: p.skinned,
            })
            .collect();
        out.extend(self.segments.iter().map(|s| RigPart {
            name: s.name.clone(),
            mesh_part: None,
            source: s.source.clone(),
            parent: s.parent.clone(),
            pivot: Some(s.pivot),
            skinned: false,
        }));
        out
    }

    /// Dominant slot of every vertex.
    pub fn vertex_labels(&self, mesh_parts: &[ModelPart], vertex_count: usize) -> Vec<u16> {
        if self.labels.len() == vertex_count {
            return self.labels.clone();
        }
        default_labels(mesh_parts, vertex_count)
    }

    /// Influences of every vertex.
    pub fn vertex_skin(&self, mesh_parts: &[ModelPart], vertex_count: usize) -> Vec<VertexSkin> {
        if self.skin.len() == vertex_count {
            return self.skin.clone();
        }
        self.vertex_labels(mesh_parts, vertex_count)
            .into_iter()
            .map(VertexSkin::hard)
            .collect()
    }
}

/// Each vertex labelled with its mesh part's slot (0 outside every part).
pub fn default_labels(mesh_parts: &[ModelPart], vertex_count: usize) -> Vec<u16> {
    let mut labels = vec![0u16; vertex_count];
    for (i, part) in mesh_parts.iter().enumerate() {
        let slot = part_palette_slot(i) as u16;
        for v in part.vertex_range.clone() {
            if v < vertex_count {
                labels[v] = slot;
            }
        }
    }
    labels
}

// ── Candidate regions (provided by the caller) ────────────────────────────────

/// Named vertex sets a [`Shape::Region`] can refer to (colour regions from
/// texture analysis, with aliases such as a role name and a colour id).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct RegionMap {
    regions: Vec<(String, Vec<u32>)>,
}

impl RegionMap {
    /// Add (or extend) a region; `vertices` need not be sorted.
    pub fn insert(&mut self, name: &str, vertices: impl IntoIterator<Item = u32>) {
        let key = name.trim().to_ascii_uppercase();
        let entry = match self.regions.iter().position(|(n, _)| *n == key) {
            Some(i) => &mut self.regions[i].1,
            None => {
                self.regions.push((key, Vec::new()));
                &mut self.regions.last_mut().expect("just pushed").1
            }
        };
        entry.extend(vertices);
        entry.sort_unstable();
        entry.dedup();
    }

    pub fn names(&self) -> Vec<&str> {
        self.regions.iter().map(|(n, _)| n.as_str()).collect()
    }

    fn get(&self, name: &str) -> Option<&[u32]> {
        let key = name.trim().to_ascii_uppercase();
        self.regions
            .iter()
            .find(|(n, _)| *n == key)
            .map(|(_, v)| v.as_slice())
    }

    pub fn vertices(&self, name: &str) -> Option<&[u32]> {
        self.get(name)
    }
}

// ── Errors ───────────────────────────────────────────────────────────────────

#[derive(Debug, Clone, PartialEq, Error)]
pub enum SegmentError {
    #[error("unknown part '{part}' (parts: {known})")]
    UnknownPart { part: String, known: String },
    #[error("'{0}' is skinned to a skeleton and can't be segmented")]
    Skinned(String),
    #[error("'{0}' has no vertices to split")]
    EmptySource(String),
    #[error(
        "the mesh of '{0}' is also drawn by another node, so its vertices can't be split for one copy"
    )]
    SharedMesh(String),
    #[error("`into` must list at least one new part")]
    NoNewParts,
    #[error("new part name must be letters, digits, '_' or '-' (got '{0}')")]
    BadName(String),
    #[error("a part named '{0}' already exists")]
    DuplicateName(String),
    #[error("too many parts: at most {max} animatable parts fit the skin palette")]
    TooManyParts { max: usize },
    #[error("{0} must be finite numbers")]
    NotFinite(String),
    #[error("{0}")]
    BadShape(String),
    #[error("unknown region '{region}' (regions: {known})")]
    UnknownRegion { region: String, known: String },
    #[error("component index {index} is out of range ('{part}' has {count} connected pieces)")]
    BadComponent {
        index: usize,
        part: String,
        count: usize,
    },
    #[error("'{name}' selects no vertices of '{part}'{hint}")]
    EmptySelection {
        name: String,
        part: String,
        hint: String,
    },
    #[error(
        "'{name}' would take every vertex of '{part}'; leave some behind or split another part"
    )]
    TakesEverything { name: String, part: String },
    #[error("parent '{parent}' of '{name}' is not a part")]
    UnknownParent { name: String, parent: String },
    #[error("blendWidth must be a finite number >= 0")]
    BadBlendWidth,
}

// ── Mesh topology helpers ────────────────────────────────────────────────────

/// Vertices of one vertex range welded by position, with the edge graph
/// between the welded groups.
#[derive(Debug, Clone)]
pub struct WeldedGraph {
    /// First vertex of the range.
    pub start: usize,
    /// Group of each vertex in the range (`group[v - start]`).
    pub group: Vec<u32>,
    /// Members of each group (absolute vertex indices).
    pub members: Vec<Vec<u32>>,
    /// Position of each group.
    pub position: Vec<Vec3>,
    /// Neighbours of each group with edge lengths.
    pub edges: Vec<Vec<(u32, f32)>>,
}

impl WeldedGraph {
    /// Weld the vertices of `range` whose positions agree to within a tiny
    /// tolerance and connect groups that share a triangle edge. Triangles
    /// with a corner outside the range are ignored.
    pub fn build(positions: &[[f32; 3]], indices: &[u32], range: std::ops::Range<usize>) -> Self {
        let range = range.start.min(positions.len())..range.end.min(positions.len());
        let start = range.start;
        let (lo, hi) = bounds(&positions[range.clone()]).unwrap_or((Vec3::ZERO, Vec3::ZERO));
        let eps = ((hi - lo).length() * 1e-6).max(1e-9);
        let mut key_to_group: HashMap<[i64; 3], u32> = HashMap::new();
        let mut group = Vec::with_capacity(range.len());
        let mut members: Vec<Vec<u32>> = Vec::new();
        let mut position = Vec::new();
        for v in range.clone() {
            let p = Vec3::from(positions[v]);
            let key = [
                (p.x / eps).round() as i64,
                (p.y / eps).round() as i64,
                (p.z / eps).round() as i64,
            ];
            let g = *key_to_group.entry(key).or_insert_with(|| {
                members.push(Vec::new());
                position.push(p);
                (members.len() - 1) as u32
            });
            members[g as usize].push(v as u32);
            group.push(g);
        }
        let mut edges: Vec<Vec<(u32, f32)>> = vec![Vec::new(); members.len()];
        let in_range = |i: u32| range.contains(&(i as usize));
        for tri in indices.chunks_exact(3) {
            if !tri.iter().all(|&i| in_range(i)) {
                continue;
            }
            let g = [0, 1, 2].map(|k| group[tri[k] as usize - start]);
            for (a, b) in [(g[0], g[1]), (g[1], g[2]), (g[2], g[0])] {
                if a == b {
                    continue;
                }
                if !edges[a as usize].iter().any(|(n, _)| *n == b) {
                    let len = position[a as usize].distance(position[b as usize]);
                    edges[a as usize].push((b, len));
                    edges[b as usize].push((a, len));
                }
            }
        }
        Self {
            start,
            group,
            members,
            position,
            edges,
        }
    }

    pub fn group_of(&self, vertex: usize) -> Option<u32> {
        vertex
            .checked_sub(self.start)
            .and_then(|i| self.group.get(i).copied())
    }

    /// Connected components of the welded graph, largest (most vertices)
    /// first; returns the component of each group and each component's
    /// groups.
    pub fn components(&self) -> (Vec<u32>, Vec<Vec<u32>>) {
        let n = self.members.len();
        let mut comp = vec![u32::MAX; n];
        let mut comps: Vec<Vec<u32>> = Vec::new();
        for seed in 0..n {
            if comp[seed] != u32::MAX {
                continue;
            }
            let id = comps.len() as u32;
            let mut stack = vec![seed as u32];
            comp[seed] = id;
            let mut groups = Vec::new();
            while let Some(g) = stack.pop() {
                groups.push(g);
                for &(m, _) in &self.edges[g as usize] {
                    if comp[m as usize] == u32::MAX {
                        comp[m as usize] = id;
                        stack.push(m);
                    }
                }
            }
            comps.push(groups);
        }
        // Largest first (by vertex count), stable on ties.
        let size = |groups: &Vec<u32>| -> usize {
            groups.iter().map(|&g| self.members[g as usize].len()).sum()
        };
        let mut order: Vec<usize> = (0..comps.len()).collect();
        order.sort_by(|&a, &b| size(&comps[b]).cmp(&size(&comps[a])).then(a.cmp(&b)));
        let mut remap = vec![0u32; comps.len()];
        for (new, &old) in order.iter().enumerate() {
            remap[old] = new as u32;
        }
        let comp: Vec<u32> = comp.into_iter().map(|c| remap[c as usize]).collect();
        let comps = order.into_iter().map(|o| comps[o].clone()).collect();
        (comp, comps)
    }

    /// Multi-source geodesic (shortest edge path) distance from `sources`,
    /// exploring no farther than `limit`. Unreached groups get `INFINITY`.
    pub fn geodesic(&self, sources: &[u32], limit: f32) -> Vec<f32> {
        let mut dist = vec![f32::INFINITY; self.members.len()];
        let mut heap = BinaryHeap::new();
        for &s in sources {
            if let Some(d) = dist.get_mut(s as usize) {
                *d = 0.0;
                heap.push(Entry(0.0, s));
            }
        }
        while let Some(Entry(d, g)) = heap.pop() {
            if d > dist[g as usize] {
                continue;
            }
            for &(m, len) in &self.edges[g as usize] {
                let nd = d + len;
                if nd <= limit && nd < dist[m as usize] {
                    dist[m as usize] = nd;
                    heap.push(Entry(nd, m));
                }
            }
        }
        dist
    }
}

/// Min-heap entry on a non-negative distance.
#[derive(PartialEq)]
struct Entry(f32, u32);
impl Eq for Entry {}
impl PartialOrd for Entry {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}
impl Ord for Entry {
    fn cmp(&self, other: &Self) -> Ordering {
        other
            .0
            .total_cmp(&self.0)
            .then_with(|| other.1.cmp(&self.1))
    }
}

/// Axis-aligned bounds; `None` when empty.
pub fn bounds(positions: &[[f32; 3]]) -> Option<(Vec3, Vec3)> {
    let mut iter = positions.iter().map(|p| Vec3::from(*p));
    let first = iter.next()?;
    Some(iter.fold((first, first), |(lo, hi), p| (lo.min(p), hi.max(p))))
}

// ── Validation and selection ─────────────────────────────────────────────────

/// Part names may be used in JSON, file names and glTF node names.
pub fn valid_part_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

fn finite3(v: &[f32; 3]) -> bool {
    v.iter().all(|x| x.is_finite())
}

fn check_shape(shape: &Shape, regions: &RegionMap) -> Result<(), SegmentError> {
    let bad = |m: &str| Err(SegmentError::BadShape(m.to_string()));
    match shape {
        Shape::Region(name) => {
            if regions.get(name).is_none() {
                let known = regions.names();
                return Err(SegmentError::UnknownRegion {
                    region: name.clone(),
                    known: if known.is_empty() {
                        "none detected".into()
                    } else {
                        known.join(", ")
                    },
                });
            }
        }
        Shape::Box { min, max } => {
            if !finite3(min) || !finite3(max) {
                return Err(SegmentError::NotFinite("box min/max".into()));
            }
            if (0..3).any(|a| min[a] > max[a]) {
                return bad("box min must be <= max on every axis");
            }
        }
        Shape::Sphere { center, radius } => {
            if !finite3(center) || !radius.is_finite() {
                return Err(SegmentError::NotFinite("sphere center/radius".into()));
            }
            if *radius <= 0.0 {
                return bad("sphere radius must be > 0");
            }
        }
        Shape::HalfSpace { point, normal } => {
            if !finite3(point) || !finite3(normal) {
                return Err(SegmentError::NotFinite("halfSpace point/normal".into()));
            }
            if Vec3::from(*normal).length_squared() <= 1e-12 {
                return bad("halfSpace normal must not be zero");
            }
        }
        Shape::Component(ComponentRef::Near(p)) => {
            if !finite3(p) {
                return Err(SegmentError::NotFinite("component near".into()));
            }
        }
        Shape::Component(ComponentRef::Index(_)) => {}
        Shape::Nearest { point, others } => {
            if !finite3(point) || !others.iter().all(finite3) {
                return Err(SegmentError::NotFinite("nearest point/others".into()));
            }
            if others.is_empty() {
                return bad("nearest needs at least one point in `others`");
            }
        }
    }
    Ok(())
}

/// Everything a selection needs to know about the split part's mesh part.
struct Scope<'a> {
    positions: &'a [[f32; 3]],
    regions: &'a RegionMap,
    graph: &'a WeldedGraph,
    component_of_group: &'a [u32],
    component_count: usize,
    part_name: &'a str,
}

impl Scope<'_> {
    fn nearest_group(&self, p: Vec3) -> Option<u32> {
        self.graph
            .position
            .iter()
            .enumerate()
            .min_by(|a, b| a.1.distance_squared(p).total_cmp(&b.1.distance_squared(p)))
            .map(|(g, _)| g as u32)
    }

    fn matcher(&self, shape: &Shape) -> Result<Box<dyn Fn(usize) -> bool + '_>, SegmentError> {
        let pos = |v: usize| Vec3::from(self.positions[v]);
        Ok(match shape {
            Shape::Region(name) => {
                let set = self.regions.get(name).unwrap_or_default();
                Box::new(move |v| set.binary_search(&(v as u32)).is_ok())
            }
            Shape::Box { min, max } => {
                let (lo, hi) = (Vec3::from(*min), Vec3::from(*max));
                Box::new(move |v| {
                    let p = pos(v);
                    p.cmpge(lo).all() && p.cmple(hi).all()
                })
            }
            Shape::Sphere { center, radius } => {
                let (c, r2) = (Vec3::from(*center), radius * radius);
                Box::new(move |v| pos(v).distance_squared(c) <= r2)
            }
            Shape::HalfSpace { point, normal } => {
                let (o, n) = (Vec3::from(*point), Vec3::from(*normal));
                Box::new(move |v| (pos(v) - o).dot(n) >= 0.0)
            }
            Shape::Component(reference) => {
                let target = match reference {
                    ComponentRef::Index(i) => {
                        if *i >= self.component_count {
                            return Err(SegmentError::BadComponent {
                                index: *i,
                                part: self.part_name.to_string(),
                                count: self.component_count,
                            });
                        }
                        *i as u32
                    }
                    ComponentRef::Near(p) => match self.nearest_group(Vec3::from(*p)) {
                        Some(g) => self.component_of_group[g as usize],
                        None => u32::MAX,
                    },
                };
                Box::new(move |v| {
                    self.graph
                        .group_of(v)
                        .is_some_and(|g| self.component_of_group[g as usize] == target)
                })
            }
            Shape::Nearest { point, others } => {
                let p0 = Vec3::from(*point);
                let others: Vec<Vec3> = others.iter().map(|o| Vec3::from(*o)).collect();
                Box::new(move |v| {
                    let p = pos(v);
                    let d = p.distance_squared(p0);
                    others.iter().all(|o| d < p.distance_squared(*o))
                })
            }
        })
    }

    fn selector(&self, selection: &Selection) -> Result<impl Fn(usize) -> bool + '_, SegmentError> {
        let include = selection
            .include
            .iter()
            .map(|s| self.matcher(s))
            .collect::<Result<Vec<_>, _>>()?;
        let require = selection
            .require
            .iter()
            .map(|s| self.matcher(s))
            .collect::<Result<Vec<_>, _>>()?;
        let exclude = selection
            .exclude
            .iter()
            .map(|s| self.matcher(s))
            .collect::<Result<Vec<_>, _>>()?;
        Ok(move |v: usize| {
            (include.is_empty() || include.iter().any(|m| m(v)))
                && require.iter().all(|m| m(v))
                && !exclude.iter().any(|m| m(v))
        })
    }
}

/// What a successful [`segment_part`] produced.
#[derive(Debug, Clone, PartialEq)]
pub struct SegmentOutcome {
    pub rig: PartRig,
    /// `(name, dominant vertex count, pivot)` of each new part.
    pub new_parts: Vec<(String, usize, Vec3)>,
    /// Vertices the split part keeps.
    pub remaining: usize,
}

/// Default blend width as a fraction of the split part's bbox diagonal.
pub const DEFAULT_BLEND_FRACTION: f32 = 0.04;

/// Apply a `part.segment` request to `rig`. Pure; the input rig is not
/// changed. `positions` / `indices` are the merged model-space mesh.
pub fn segment_part(
    mesh_parts: &[ModelPart],
    rig: &PartRig,
    positions: &[[f32; 3]],
    indices: &[u32],
    regions: &RegionMap,
    request: &SegmentRequest,
) -> Result<SegmentOutcome, SegmentError> {
    let rig_parts = rig.parts(mesh_parts);
    let known = || {
        rig_parts
            .iter()
            .map(|p| p.name.as_str())
            .collect::<Vec<_>>()
            .join(", ")
    };
    let source_index = rig_parts
        .iter()
        .position(|p| p.name == request.part)
        .ok_or_else(|| SegmentError::UnknownPart {
            part: request.part.clone(),
            known: known(),
        })?;
    let source = &rig_parts[source_index];
    if source.skinned {
        return Err(SegmentError::Skinned(source.name.clone()));
    }
    let mesh_index = mesh_parts
        .iter()
        .position(|p| p.name == source.source)
        .ok_or_else(|| SegmentError::EmptySource(source.name.clone()))?;
    let mesh_part = &mesh_parts[mesh_index];
    if mesh_parts
        .iter()
        .any(|p| p.name != mesh_part.name && p.mesh == mesh_part.mesh)
    {
        return Err(SegmentError::SharedMesh(source.name.clone()));
    }

    // Request checks.
    if request.into.is_empty() {
        return Err(SegmentError::NoNewParts);
    }
    if rig_parts.len() + request.into.len() >= MAX_BONES {
        return Err(SegmentError::TooManyParts { max: MAX_BONES - 1 });
    }
    let mut new_names: Vec<&str> = Vec::new();
    for spec in &request.into {
        if !valid_part_name(&spec.name) {
            return Err(SegmentError::BadName(spec.name.clone()));
        }
        if rig_parts.iter().any(|p| p.name == spec.name) || new_names.contains(&spec.name.as_str())
        {
            return Err(SegmentError::DuplicateName(spec.name.clone()));
        }
        new_names.push(&spec.name);
        if let Some(p) = &spec.pivot {
            if !finite3(p) {
                return Err(SegmentError::NotFinite(format!("pivot of '{}'", spec.name)));
            }
        }
        if spec
            .blend_width
            .is_some_and(|w| !(w.is_finite() && w >= 0.0))
        {
            return Err(SegmentError::BadBlendWidth);
        }
        for shape in spec
            .select
            .include
            .iter()
            .chain(&spec.select.require)
            .chain(&spec.select.exclude)
        {
            check_shape(shape, regions)?;
        }
    }
    for spec in &request.into {
        if let Some(Some(parent)) = &spec.parent {
            if !rig_parts.iter().any(|p| p.name == *parent) && !new_names.contains(&parent.as_str())
            {
                return Err(SegmentError::UnknownParent {
                    name: spec.name.clone(),
                    parent: parent.clone(),
                });
            }
        }
    }
    // Parents among the new parts must not form a cycle.
    for spec in &request.into {
        let mut cursor = spec.name.as_str();
        let mut steps = 0;
        while let Some(next) = request
            .into
            .iter()
            .find(|s| s.name == cursor)
            .and_then(|s| s.parent.as_ref())
            .and_then(|p| p.as_deref())
        {
            steps += 1;
            if steps > request.into.len() {
                return Err(SegmentError::BadShape(format!(
                    "parents of the new parts form a cycle through '{}'",
                    spec.name
                )));
            }
            cursor = next;
        }
    }

    let vertex_count = positions.len();
    let mut labels = rig.vertex_labels(mesh_parts, vertex_count);
    let source_slot = part_palette_slot(source_index) as u16;
    let range = mesh_part.vertex_range.start.min(vertex_count)
        ..mesh_part.vertex_range.end.min(vertex_count);
    let candidates: Vec<usize> = range
        .clone()
        .filter(|&v| labels[v] == source_slot)
        .collect();
    if candidates.is_empty() {
        return Err(SegmentError::EmptySource(source.name.clone()));
    }
    let (lo, hi) = bounds(&candidates.iter().map(|&v| positions[v]).collect::<Vec<_>>())
        .unwrap_or((Vec3::ZERO, Vec3::ZERO));
    let blend_width = match request.blend_width {
        Some(w) if w.is_finite() && w >= 0.0 => w,
        Some(_) => return Err(SegmentError::BadBlendWidth),
        None => (hi - lo).length() * DEFAULT_BLEND_FRACTION,
    };

    let graph = WeldedGraph::build(positions, indices, range.clone());
    let (component_of_group, components) = graph.components();
    let scope = Scope {
        positions,
        regions,
        graph: &graph,
        component_of_group: &component_of_group,
        component_count: components.len(),
        part_name: &source.name,
    };

    // Assign: later specs win.
    let first_new_slot = rig_parts.len();
    let mut assigned: Vec<Option<usize>> = vec![None; candidates.len()];
    for (k, spec) in request.into.iter().enumerate() {
        let select = scope.selector(&spec.select)?;
        for (i, &v) in candidates.iter().enumerate() {
            if select(v) {
                assigned[i] = Some(k);
            }
        }
    }
    for (i, &v) in candidates.iter().enumerate() {
        if let Some(k) = assigned[i] {
            labels[v] = part_palette_slot(first_new_slot + k) as u16;
        }
    }
    // Weld: every group takes its majority label (ties → the later part).
    for members in &graph.members {
        if members.len() < 2 {
            continue;
        }
        let mut counts: BTreeMap<u16, usize> = BTreeMap::new();
        for &v in members {
            *counts.entry(labels[v as usize]).or_default() += 1;
        }
        let best = counts
            .iter()
            .max_by(|a, b| a.1.cmp(b.1).then(a.0.cmp(b.0)))
            .map(|(l, _)| *l)
            .unwrap_or(source_slot);
        for &v in members {
            labels[v as usize] = best;
        }
    }

    // Every new part must own something, and something must stay behind
    // unless the new parts are explicitly the whole thing.
    let mut new_parts = Vec::new();
    let mut segments = rig.segments.clone();
    for (k, spec) in request.into.iter().enumerate() {
        let slot = part_palette_slot(first_new_slot + k) as u16;
        let owned: Vec<[f32; 3]> = range
            .clone()
            .filter(|&v| labels[v] == slot)
            .map(|v| positions[v])
            .collect();
        let Some((plo, phi)) = bounds(&owned) else {
            let elsewhere = selection_elsewhere(
                &scope,
                spec,
                &labels,
                &rig_parts,
                range.clone(),
                source_slot,
            );
            return Err(SegmentError::EmptySelection {
                name: spec.name.clone(),
                part: source.name.clone(),
                hint: elsewhere,
            });
        };
        let pivot = spec.pivot.map(Vec3::from).unwrap_or((plo + phi) * 0.5);
        let parent = match &spec.parent {
            None => Some(source.name.clone()),
            Some(p) => p.clone(),
        };
        segments.push(SegmentPart {
            name: spec.name.clone(),
            source: source.source.clone(),
            parent,
            pivot: pivot.to_array(),
            blend_width: spec.blend_width.unwrap_or(blend_width),
        });
        new_parts.push((spec.name.clone(), owned.len(), pivot));
    }
    let remaining = range.clone().filter(|&v| labels[v] == source_slot).count();
    if remaining == 0 && request.into.len() == 1 {
        return Err(SegmentError::TakesEverything {
            name: request.into[0].name.clone(),
            part: source.name.clone(),
        });
    }

    let mut out = rig.clone();
    out.segments = segments;
    let widths = slot_blend_widths(mesh_parts.len(), &out.segments);
    out.skin = compute_skin(positions, indices, mesh_parts, &labels, &widths);
    out.labels = labels;
    Ok(SegmentOutcome {
        rig: out,
        new_parts,
        remaining,
    })
}

/// When a selection matched nothing, say which other parts own vertices it
/// would have matched, so the caller knows which part to split instead.
fn selection_elsewhere(
    scope: &Scope<'_>,
    spec: &NewPartSpec,
    labels: &[u16],
    rig_parts: &[RigPart],
    range: std::ops::Range<usize>,
    source_slot: u16,
) -> String {
    let Ok(select) = scope.selector(&spec.select) else {
        return String::new();
    };
    let mut owners: BTreeMap<String, usize> = BTreeMap::new();
    for v in range {
        if labels[v] != source_slot && select(v) {
            let slot = labels[v] as usize;
            if let Some(part) = slot.checked_sub(1).and_then(|i| rig_parts.get(i)) {
                *owners.entry(part.name.clone()).or_default() += 1;
            }
        }
    }
    if owners.is_empty() {
        String::new()
    } else {
        let list: Vec<String> = owners
            .into_iter()
            .map(|(n, c)| format!("'{n}' ({c})"))
            .collect();
        format!(
            "; matching vertices belong to {}, split that part instead",
            list.join(", ")
        )
    }
}

/// Blend width of every palette slot (mesh parts 0, segments theirs).
pub fn slot_blend_widths(mesh_part_count: usize, segments: &[SegmentPart]) -> Vec<f32> {
    let mut widths = vec![0.0; MAX_BONES];
    for (k, s) in segments.iter().enumerate() {
        let slot = part_palette_slot(mesh_part_count + k) as usize;
        if slot > 0 {
            widths[slot] = s.blend_width.max(0.0);
        }
    }
    widths
}

/// `f(0) = 1`, `f(1) = 0`, flat at both ends.
fn falloff(x: f32) -> f32 {
    let x = x.clamp(0.0, 1.0);
    let s = x * x * (3.0 - 2.0 * x);
    1.0 - s
}

/// Soft weights from dominant labels. Within each mesh part, a vertex near
/// a seam with another label (geodesic distance `d` < the pair's blend
/// width `w`, the larger of the two parts' widths) gets raw weight
/// `f(d / w)` for it against 1 for its own label; the four largest are kept
/// and normalised. Welded vertices get identical weights.
pub fn compute_skin(
    positions: &[[f32; 3]],
    indices: &[u32],
    mesh_parts: &[ModelPart],
    labels: &[u16],
    slot_widths: &[f32],
) -> Vec<VertexSkin> {
    let mut skin: Vec<VertexSkin> = labels.iter().map(|&l| VertexSkin::hard(l)).collect();
    let width_of = |slot: u16| slot_widths.get(slot as usize).copied().unwrap_or(0.0);
    for part in mesh_parts {
        let range =
            part.vertex_range.start.min(labels.len())..part.vertex_range.end.min(labels.len());
        if range.is_empty() {
            continue;
        }
        let mut present: Vec<u16> = labels[range.clone()].to_vec();
        present.sort_unstable();
        present.dedup();
        if present.len() < 2 {
            continue;
        }
        let max_width = present.iter().map(|&l| width_of(l)).fold(0.0, f32::max);
        if max_width <= 0.0 {
            continue;
        }
        let graph = WeldedGraph::build(positions, indices, range.clone());
        let group_label: Vec<u16> = graph
            .members
            .iter()
            .map(|m| labels[m[0] as usize])
            .collect();
        // Geodesic distance from each label's groups.
        let distances: Vec<(u16, Vec<f32>)> = present
            .iter()
            .map(|&l| {
                let sources: Vec<u32> = (0..graph.members.len() as u32)
                    .filter(|&g| group_label[g as usize] == l)
                    .collect();
                (l, graph.geodesic(&sources, max_width))
            })
            .collect();
        for (g, members) in graph.members.iter().enumerate() {
            let own = group_label[g];
            let mut raw: Vec<(u16, f32)> = vec![(own, 1.0)];
            for (l, dist) in &distances {
                if *l == own {
                    continue;
                }
                let w = width_of(own).max(width_of(*l));
                let d = dist[g];
                if w > 0.0 && d < w {
                    let f = falloff(d / w);
                    if f > 1e-4 {
                        raw.push((*l, f));
                    }
                }
            }
            if raw.len() == 1 {
                continue;
            }
            raw.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
            raw.truncate(4);
            let sum: f32 = raw.iter().map(|r| r.1).sum();
            let mut vs = VertexSkin {
                joints: [0; 4],
                weights: [0.0; 4],
            };
            for (k, (l, w)) in raw.iter().enumerate() {
                vs.joints[k] = *l;
                vs.weights[k] = w / sum;
            }
            for &v in members {
                skin[v as usize] = vs;
            }
        }
    }
    skin
}

// ── Merge (undo a segmentation without the undo stack) ───────────────────────

/// Fold `name` (a segment) and every segment carved out of it or riding on
/// it back into the part it was carved from. Returns the removed names.
pub fn merge_segment(
    mesh_parts: &[ModelPart],
    rig: &PartRig,
    positions: &[[f32; 3]],
    indices: &[u32],
    name: &str,
) -> Result<(PartRig, Vec<String>), SegmentError> {
    let rig_parts = rig.parts(mesh_parts);
    let Some(k) = rig.segments.iter().position(|s| s.name == name) else {
        return Err(SegmentError::UnknownPart {
            part: name.to_string(),
            known: rig
                .segments
                .iter()
                .map(|s| s.name.as_str())
                .collect::<Vec<_>>()
                .join(", "),
        });
    };
    // Who receives the vertices: the segment's parent if it is in the same
    // mesh part, else the mesh part itself.
    let target_name = rig.segments[k]
        .parent
        .clone()
        .filter(|p| {
            rig_parts
                .iter()
                .any(|r| r.name == *p && r.source == rig.segments[k].source)
        })
        .unwrap_or_else(|| rig.segments[k].source.clone());
    // Remove the segment and its descendants (by parent).
    let mut removed = vec![name.to_string()];
    loop {
        let more: Vec<String> = rig
            .segments
            .iter()
            .filter(|s| {
                !removed.contains(&s.name) && s.parent.as_ref().is_some_and(|p| removed.contains(p))
            })
            .map(|s| s.name.clone())
            .collect();
        if more.is_empty() {
            break;
        }
        removed.extend(more);
    }
    let removed_has_target = removed.contains(&target_name);
    let target_name = if removed_has_target {
        rig.segments[k].source.clone()
    } else {
        target_name
    };
    let slot_of = |n: &str| {
        rig_parts
            .iter()
            .position(|r| r.name == n)
            .map(|i| part_palette_slot(i) as u16)
    };
    let target_old = slot_of(&target_name).unwrap_or(0);
    let removed_slots: Vec<u16> = removed.iter().filter_map(|n| slot_of(n)).collect();
    let mut out = rig.clone();
    out.segments.retain(|s| !removed.contains(&s.name));
    // Old slot → new slot.
    let new_parts = out.parts(mesh_parts);
    let remap = |old: u16| -> u16 {
        let old = if removed_slots.contains(&old) {
            target_old
        } else {
            old
        };
        let name = (old as usize)
            .checked_sub(1)
            .and_then(|i| rig_parts.get(i))
            .map(|p| p.name.as_str());
        name.and_then(|n| new_parts.iter().position(|p| p.name == n))
            .map(|i| part_palette_slot(i) as u16)
            .unwrap_or(0)
    };
    let labels: Vec<u16> = rig
        .vertex_labels(mesh_parts, positions.len())
        .into_iter()
        .map(remap)
        .collect();
    if out.segments.is_empty() {
        out.labels.clear();
        out.skin.clear();
    } else {
        let widths = slot_blend_widths(mesh_parts.len(), &out.segments);
        out.skin = compute_skin(positions, indices, mesh_parts, &labels, &widths);
        out.labels = labels;
    }
    Ok((out, removed))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// A 2×1×N strip of quads along +Z: a "neck" of `n` rings, two
    /// vertices per ring at x = ±1, plus a duplicated (welded) copy of
    /// ring 2 used by the second half of the triangles (a UV seam).
    fn strip(n: usize) -> (Vec<[f32; 3]>, Vec<u32>) {
        let mut positions = Vec::new();
        for i in 0..n {
            positions.push([-1.0, 0.0, i as f32]);
            positions.push([1.0, 0.0, i as f32]);
        }
        // Seam copy of ring 2.
        let seam = positions.len() as u32;
        positions.push([-1.0, 0.0, 2.0]);
        positions.push([1.0, 0.0, 2.0]);
        let mut indices = Vec::new();
        for i in 0..n - 1 {
            let (mut a, mut b) = ((2 * i) as u32, (2 * i + 1) as u32);
            let (c, d) = ((2 * i + 2) as u32, (2 * i + 3) as u32);
            if i == 2 {
                a = seam;
                b = seam + 1;
            }
            indices.extend([a, b, d, a, d, c]);
        }
        (positions, indices)
    }

    fn mesh_part(name: &str, count: usize) -> ModelPart {
        ModelPart {
            name: name.into(),
            node: Some(0),
            mesh: 0,
            vertex_range: 0..count,
            world: glam::Mat4::IDENTITY,
            skinned: false,
            bounds_min: Vec3::ZERO,
            bounds_max: Vec3::ONE,
            primitives: Vec::new(),
        }
    }

    fn request(value: serde_json::Value) -> SegmentRequest {
        serde_json::from_value(value).unwrap()
    }

    fn slot_counts(labels: &[u16]) -> BTreeMap<u16, usize> {
        let mut m = BTreeMap::new();
        for &l in labels {
            *m.entry(l).or_default() += 1;
        }
        m
    }

    #[test]
    fn payload_json_shapes_parse() {
        let r = request(json!({
            "part": "duck",
            "blendWidth": 0.02,
            "into": [
                { "name": "head", "select": { "include": [ { "sphere": { "center": [0, 1, 0], "radius": 0.4 } } ] },
                  "pivot": [0, 0.9, 0] },
                { "name": "lower_beak", "parent": "head",
                  "select": { "include": [ { "region": "BEAK" } ],
                              "exclude": [ { "halfSpace": { "point": [0, 1.1, 0], "normal": [0, 1, 0] } } ] } },
                { "name": "tail", "parent": null,
                  "select": { "include": [ { "component": { "near": [0, 0, -1] } }, { "component": { "index": 1 } },
                                           { "box": { "min": [0, 0, 0], "max": [1, 1, 1] } },
                                           { "nearest": { "point": [0, 0, 0], "others": [[1, 1, 1]] } } ] } }
            ]
        }));
        assert_eq!(r.into.len(), 3);
        assert_eq!(r.into[0].parent, None, "absent = default (the split part)");
        assert_eq!(r.into[1].parent, Some(Some("head".into())));
        assert_eq!(r.into[2].parent, Some(None), "null = no parent");
        assert!(matches!(
            r.into[1].select.exclude[0],
            Shape::HalfSpace { .. }
        ));
        // Round trip keeps the distinction.
        let back = serde_json::to_value(&r).unwrap();
        assert!(back["into"][0].get("parent").is_none());
        assert_eq!(back["into"][2]["parent"], json!(null));
        assert_eq!(serde_json::from_value::<SegmentRequest>(back).unwrap(), r);
        // Unknown keys and shapes are rejected.
        assert!(serde_json::from_value::<SegmentRequest>(json!({
            "part": "duck", "into": [ { "name": "x", "select": { "include": [ { "cone": {} } ] } } ]
        }))
        .is_err());
        assert!(serde_json::from_value::<SegmentRequest>(json!({
            "part": "duck", "into": [], "width": 1
        }))
        .is_err());
    }

    #[test]
    fn half_space_box_sphere_and_nearest_select_the_right_rings() {
        let (positions, indices) = strip(8);
        let parts = [mesh_part("neck", positions.len())];
        let regions = RegionMap::default();
        let run = |shape: serde_json::Value| {
            let r = request(json!({ "part": "neck", "blendWidth": 0,
                "into": [ { "name": "tip", "select": { "include": [ shape ] } } ] }));
            segment_part(
                &parts,
                &PartRig::default(),
                &positions,
                &indices,
                &regions,
                &r,
            )
        };
        // z >= 5 → rings 5, 6, 7.
        let out = run(json!({ "halfSpace": { "point": [0, 0, 5], "normal": [0, 0, 1] } })).unwrap();
        assert_eq!(out.new_parts[0].1, 6);
        assert_eq!(out.remaining, positions.len() - 6);
        assert_eq!(out.rig.segments[0].parent.as_deref(), Some("neck"));
        // Default pivot: bbox centre of the new part.
        assert!(out.new_parts[0]
            .2
            .abs_diff_eq(Vec3::new(0.0, 0.0, 6.0), 1e-6));
        let out = run(json!({ "box": { "min": [-2, -1, 0.5], "max": [2, 1, 1.5] } })).unwrap();
        assert_eq!(out.new_parts[0].1, 2);
        let out = run(json!({ "sphere": { "center": [1, 0, 7], "radius": 0.1 } })).unwrap();
        assert_eq!(out.new_parts[0].1, 1);
        let out = run(json!({ "nearest": { "point": [0, 0, 7], "others": [[0, 0, 0]] } })).unwrap();
        assert_eq!(out.new_parts[0].1, 8, "rings 4..=7 are closer to z=7");
        // Taking everything with one part is an error; nothing at all too.
        assert!(matches!(
            run(json!({ "box": { "min": [-9, -9, -9], "max": [9, 9, 9] } })),
            Err(SegmentError::TakesEverything { .. })
        ));
        assert!(matches!(
            run(json!({ "sphere": { "center": [50, 0, 0], "radius": 1 } })),
            Err(SegmentError::EmptySelection { .. })
        ));
    }

    #[test]
    fn include_require_exclude_combine() {
        let (positions, indices) = strip(8);
        let parts = [mesh_part("neck", positions.len())];
        let mut regions = RegionMap::default();
        // "BEAK": rings 4..=7 on the +x side only.
        regions.insert(
            "beak",
            (0..positions.len() as u32)
                .filter(|&v| positions[v as usize][2] >= 4.0 && positions[v as usize][0] > 0.0),
        );
        let r = request(json!({ "part": "neck", "blendWidth": 0, "into": [
            { "name": "lower_beak", "select": {
                "include": [ { "region": "Beak" } ],
                "require": [ { "box": { "min": [-5, -5, 0], "max": [5, 5, 6.5] } } ],
                "exclude": [ { "halfSpace": { "point": [0, 0, 5.5], "normal": [0, 0, 1] } } ] } } ] }));
        let out = segment_part(
            &parts,
            &PartRig::default(),
            &positions,
            &indices,
            &regions,
            &r,
        )
        .unwrap();
        // +x vertices of rings 4 and 5.
        assert_eq!(out.new_parts[0].1, 2);
        let slot = out.rig.labels[9];
        assert_eq!(slot, 2);
        assert_eq!(out.rig.labels[11], 2);
        assert_eq!(out.rig.labels[13], 1, "ring 6 excluded");
        // Unknown region names list what exists.
        let r = request(json!({ "part": "neck", "into": [
            { "name": "x", "select": { "include": [ { "region": "WING" } ] } } ] }));
        let err = segment_part(
            &parts,
            &PartRig::default(),
            &positions,
            &indices,
            &regions,
            &r,
        )
        .unwrap_err();
        assert!(err.to_string().contains("BEAK"), "{err}");
    }

    #[test]
    fn later_parts_win_and_parents_pivots_are_recorded() {
        let (positions, indices) = strip(8);
        let parts = [mesh_part("duck", positions.len())];
        let r = request(json!({ "part": "duck", "blendWidth": 0, "into": [
            { "name": "head", "pivot": [0, 0, 4],
              "select": { "include": [ { "halfSpace": { "point": [0, 0, 4], "normal": [0, 0, 1] } } ] } },
            { "name": "beak", "parent": "head", "pivot": [0, 0, 6],
              "select": { "include": [ { "halfSpace": { "point": [0, 0, 6], "normal": [0, 0, 1] } } ] } } ] }));
        let out = segment_part(
            &parts,
            &PartRig::default(),
            &positions,
            &indices,
            &RegionMap::default(),
            &r,
        )
        .unwrap();
        let names: Vec<_> = out.rig.parts(&parts).into_iter().map(|p| p.name).collect();
        assert_eq!(names, ["duck", "head", "beak"]);
        let counts = slot_counts(&out.rig.labels);
        // duck: rings 0-3 (8 + seam copy 2) ; head: rings 4,5 ; beak: 6,7.
        assert_eq!(counts[&1], 10);
        assert_eq!(counts[&2], 4);
        assert_eq!(counts[&3], 4);
        assert_eq!(out.rig.segments[0].parent.as_deref(), Some("duck"));
        assert_eq!(out.rig.segments[1].parent.as_deref(), Some("head"));
        assert_eq!(out.rig.segments[1].pivot, [0.0, 0.0, 6.0]);

        // A second split of "head" and errors on names / parents.
        let again = request(json!({ "part": "head", "into": [
            { "name": "head", "select": {} } ] }));
        assert!(matches!(
            segment_part(
                &parts,
                &out.rig,
                &positions,
                &indices,
                &RegionMap::default(),
                &again
            ),
            Err(SegmentError::DuplicateName(_))
        ));
        let orphan = request(json!({ "part": "head", "into": [
            { "name": "crest", "parent": "hat", "select": {} } ] }));
        assert!(matches!(
            segment_part(
                &parts,
                &out.rig,
                &positions,
                &indices,
                &RegionMap::default(),
                &orphan
            ),
            Err(SegmentError::UnknownParent { .. })
        ));
        // Selecting beak vertices from "duck" finds none and says who owns them.
        let wrong = request(json!({ "part": "duck", "into": [ { "name": "tip",
            "select": { "include": [ { "sphere": { "center": [0, 0, 7], "radius": 1.5 } } ] } } ] }));
        let err = segment_part(
            &parts,
            &out.rig,
            &positions,
            &indices,
            &RegionMap::default(),
            &wrong,
        )
        .unwrap_err();
        assert!(err.to_string().contains("'beak'"), "{err}");
    }

    #[test]
    fn welded_seam_vertices_share_label_and_weights() {
        let (positions, indices) = strip(8);
        let parts = [mesh_part("neck", positions.len())];
        // A region that contains ring 2 but NOT its seam copy: welding must
        // still give both copies the same label and weights.
        let mut regions = RegionMap::default();
        regions.insert("front", [4u32, 5, 6, 7, 8, 9, 10, 11]);
        let r = request(json!({ "part": "neck", "blendWidth": 1.5, "into": [
            { "name": "front", "select": { "include": [ { "region": "front" } ] } } ] }));
        let out = segment_part(
            &parts,
            &PartRig::default(),
            &positions,
            &indices,
            &regions,
            &r,
        )
        .unwrap();
        let (seam_a, ring2_a) = (16usize, 4usize);
        assert_eq!(out.rig.labels[seam_a], out.rig.labels[ring2_a]);
        assert_eq!(out.rig.skin[seam_a], out.rig.skin[ring2_a]);
        assert_eq!(out.rig.skin[seam_a + 1], out.rig.skin[ring2_a + 1]);
    }

    #[test]
    fn soft_weights_fade_over_the_blend_width_and_sum_to_one() {
        let (positions, indices) = strip(12);
        let parts = [mesh_part("neck", positions.len())];
        let r = request(json!({ "part": "neck", "blendWidth": 2.5, "into": [
            { "name": "head", "select": { "include": [
                { "halfSpace": { "point": [0, 0, 6], "normal": [0, 0, 1] } } ] } } ] }));
        let out = segment_part(
            &parts,
            &PartRig::default(),
            &positions,
            &indices,
            &RegionMap::default(),
            &r,
        )
        .unwrap();
        let weight_of = |v: usize, slot: u16| -> f32 {
            let s = out.rig.skin[v];
            (0..4)
                .filter(|&k| s.joints[k] == slot)
                .map(|k| s.weights[k])
                .sum()
        };
        for s in &out.rig.skin {
            let sum: f32 = s.weights.iter().sum();
            assert!((sum - 1.0).abs() < 1e-5);
        }
        // Head weight along the strip: monotone, ~0 far below the seam,
        // ~1 far above, near 50/50 at the seam (rings 5 | 6).
        let w: Vec<f32> = (0..12).map(|ring| weight_of(2 * ring, 2)).collect();
        for pair in w.windows(2) {
            assert!(pair[1] >= pair[0] - 1e-6, "{w:?}");
        }
        assert_eq!(w[0], 0.0);
        assert_eq!(w[11], 1.0);
        assert!(w[5] > 0.25 && w[5] < 0.5, "{w:?}");
        assert!(w[6] > 0.5 && w[6] < 0.75, "{w:?}");
        assert!(w[2] < 0.01 && w[9] > 0.99, "{w:?}");
        // Zero width: hard edge.
        let r0 = SegmentRequest {
            blend_width: Some(0.0),
            ..r.clone()
        };
        // A part's own width wins over the request's.
        let mut own = r0.clone();
        own.into[0].blend_width = Some(2.5);
        let soft = segment_part(
            &parts,
            &PartRig::default(),
            &positions,
            &indices,
            &RegionMap::default(),
            &own,
        )
        .unwrap();
        assert_eq!(soft.rig.segments[0].blend_width, 2.5);
        assert_eq!(soft.rig.skin, out.rig.skin);
        let hard = segment_part(
            &parts,
            &PartRig::default(),
            &positions,
            &indices,
            &RegionMap::default(),
            &r0,
        )
        .unwrap();
        assert!(hard.rig.skin.iter().all(|s| s.weights[0] == 1.0));
    }

    #[test]
    fn separate_shells_do_not_blend_across_a_gap() {
        // Two disconnected strips side by side: blending is geodesic.
        let (mut positions, mut indices) = strip(4);
        let n = positions.len() as u32;
        let (p2, i2) = strip(4);
        positions.extend(p2.iter().map(|p| [p[0], 0.05, p[2]]));
        indices.extend(i2.iter().map(|i| i + n));
        let parts = [mesh_part("beak", positions.len())];
        let r = request(json!({ "part": "beak", "blendWidth": 1.0, "into": [
            { "name": "lower", "select": { "include": [ { "component": { "near": [0, 0.05, 1] } } ] } } ] }));
        let out = segment_part(
            &parts,
            &PartRig::default(),
            &positions,
            &indices,
            &RegionMap::default(),
            &r,
        )
        .unwrap();
        assert_eq!(out.new_parts[0].1, n as usize);
        assert!(
            out.rig.skin.iter().all(|s| s.weights[0] == 1.0),
            "no blending across the gap"
        );
        // Component by index: 0 and 1 are the two shells (equal size, stable order).
        let by_index = request(json!({ "part": "beak", "into": [
            { "name": "first", "select": { "include": [ { "component": { "index": 0 } } ] } } ] }));
        let out = segment_part(
            &parts,
            &PartRig::default(),
            &positions,
            &indices,
            &RegionMap::default(),
            &by_index,
        )
        .unwrap();
        assert_eq!(out.new_parts[0].1, n as usize);
        let bad = request(json!({ "part": "beak", "into": [
            { "name": "x", "select": { "include": [ { "component": { "index": 5 } } ] } } ] }));
        assert!(matches!(
            segment_part(
                &parts,
                &PartRig::default(),
                &positions,
                &indices,
                &RegionMap::default(),
                &bad
            ),
            Err(SegmentError::BadComponent { count: 2, .. })
        ));
    }

    #[test]
    fn validation_rejects_bad_requests() {
        let (positions, indices) = strip(4);
        let parts = [mesh_part("p", positions.len())];
        let regions = RegionMap::default();
        let run = |v: serde_json::Value| {
            segment_part(
                &parts,
                &PartRig::default(),
                &positions,
                &indices,
                &regions,
                &request(v),
            )
        };
        let sel = json!({ "include": [ { "sphere": { "center": [0, 0, 0], "radius": 0.5 } } ] });
        assert!(matches!(
            run(json!({ "part": "q", "into": [ { "name": "a", "select": sel } ] })),
            Err(SegmentError::UnknownPart { .. })
        ));
        assert!(matches!(
            run(json!({ "part": "p", "into": [] })),
            Err(SegmentError::NoNewParts)
        ));
        assert!(matches!(
            run(json!({ "part": "p", "into": [ { "name": "a b", "select": sel } ] })),
            Err(SegmentError::BadName(_))
        ));
        assert!(matches!(
            run(json!({ "part": "p", "into": [ { "name": "p", "select": sel } ] })),
            Err(SegmentError::DuplicateName(_))
        ));
        assert!(matches!(
            run(
                json!({ "part": "p", "blendWidth": -1, "into": [ { "name": "a", "select": sel } ] })
            ),
            Err(SegmentError::BadBlendWidth)
        ));
        assert!(matches!(
            run(json!({ "part": "p", "into": [ { "name": "a",
            "select": { "include": [ { "sphere": { "center": [0, 0, 0], "radius": 0 } } ] } } ] })),
            Err(SegmentError::BadShape(_))
        ));
        assert!(matches!(
            run(json!({ "part": "p", "into": [ { "name": "a",
            "select": { "include": [ { "halfSpace": { "point": [0, 0, 0], "normal": [0, 0, 0] } } ] } } ] })),
            Err(SegmentError::BadShape(_))
        ));
        assert!(matches!(
            run(json!({ "part": "p", "into": [ { "name": "a",
            "select": { "include": [ { "box": { "min": [1, 0, 0], "max": [0, 1, 1] } } ] } } ] })),
            Err(SegmentError::BadShape(_))
        ));
        assert!(matches!(
            run(json!({ "part": "p", "into": [
            { "name": "a", "parent": "b", "select": sel },
            { "name": "b", "parent": "a", "select": sel } ] })),
            Err(SegmentError::BadShape(_))
        ));
        let mut skinned = parts.clone();
        skinned[0].skinned = true;
        let r = request(json!({ "part": "p", "into": [ { "name": "a", "select": sel } ] }));
        assert!(matches!(
            segment_part(
                &skinned,
                &PartRig::default(),
                &positions,
                &indices,
                &regions,
                &r
            ),
            Err(SegmentError::Skinned(_))
        ));
        let mut shared = vec![parts[0].clone(), parts[0].clone()];
        shared[1].name = "copy".into();
        assert!(matches!(
            segment_part(
                &shared,
                &PartRig::default(),
                &positions,
                &indices,
                &regions,
                &r
            ),
            Err(SegmentError::SharedMesh(_))
        ));
    }

    #[test]
    fn merge_folds_a_segment_and_its_children_back() {
        let (positions, indices) = strip(8);
        let parts = [mesh_part("duck", positions.len())];
        let r = request(json!({ "part": "duck", "into": [
            { "name": "head", "select": { "include": [ { "halfSpace": { "point": [0, 0, 4], "normal": [0, 0, 1] } } ] } },
            { "name": "beak", "parent": "head", "select": { "include": [ { "halfSpace": { "point": [0, 0, 6], "normal": [0, 0, 1] } } ] } },
            { "name": "tail", "select": { "include": [ { "halfSpace": { "point": [0, 0, 0.5], "normal": [0, 0, -1] } } ] } } ] }));
        let out = segment_part(
            &parts,
            &PartRig::default(),
            &positions,
            &indices,
            &RegionMap::default(),
            &r,
        )
        .unwrap();
        let (merged, removed) =
            merge_segment(&parts, &out.rig, &positions, &indices, "head").unwrap();
        assert_eq!(removed, ["head", "beak"]);
        let names: Vec<_> = merged.parts(&parts).into_iter().map(|p| p.name).collect();
        assert_eq!(names, ["duck", "tail"]);
        let counts = slot_counts(&merged.labels);
        assert_eq!(counts[&2], 2, "tail kept, now slot 2");
        assert_eq!(counts[&1], positions.len() - 2);
        let (none, _) = merge_segment(&parts, &merged, &positions, &indices, "tail").unwrap();
        assert!(none.is_default());
        assert!(merge_segment(&parts, &none, &positions, &indices, "tail").is_err());
    }

    #[test]
    fn rig_parts_list_mesh_parts_then_segments() {
        let parts = [mesh_part("a", 3), mesh_part("b", 0)];
        let mut rig = PartRig::default();
        rig.mesh_pivots.insert("b".into(), [1.0, 2.0, 3.0]);
        rig.segments.push(SegmentPart {
            name: "c".into(),
            source: "a".into(),
            parent: Some("a".into()),
            pivot: [0.0; 3],
            blend_width: 0.0,
        });
        let list = rig.parts(&parts);
        assert_eq!(list.len(), 3);
        assert_eq!(list[1].pivot, Some([1.0, 2.0, 3.0]));
        assert_eq!(list[2].mesh_part, None);
        assert_eq!(rig.vertex_skin(&parts, 3)[0], VertexSkin::hard(1));
    }
}
