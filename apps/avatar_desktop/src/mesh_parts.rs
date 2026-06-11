//! Stage 37 — Visual mesh-part recognition for unrigged meshes.
//!
//! A single static mesh (e.g. the rubber duck) carries all its visual variety
//! in the base-colour texture, not in separate sub-meshes. To let the AI *see*
//! parts it could later rig (BEAK, EYE, BODY, FOOT), we sample the texture at
//! each vertex's UV, quantise the colour into buckets, cluster vertices by
//! bucket into spatial regions, and label each region by colour + position for
//! the detected character type.
//!
//! The pipeline is pure and unit-tested bottom-up; the App glue (retaining the
//! texture + UVs and feeding `LiveContext`) lives outside.

use image::{DynamicImage, GenericImageView};

use crate::ai_contract::CharacterType;

// ── Chunk 1 — Colour bucket classifier ────────────────────────────────────────

/// A coarse colour category. Detection only needs broad buckets, not exact hues.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ColorBucket {
    Yellow,
    Orange,
    Red,
    White,
    Black,
    Grey,
    Blue,
    Green,
    Other,
}

impl ColorBucket {
    /// Lowercase label used in the AI prompt ("orange", "yellow", …).
    pub fn label(self) -> &'static str {
        match self {
            Self::Yellow => "yellow",
            Self::Orange => "orange",
            Self::Red => "red",
            Self::White => "white",
            Self::Black => "black",
            Self::Grey => "grey",
            Self::Blue => "blue",
            Self::Green => "green",
            Self::Other => "other",
        }
    }
}

/// Classify an sRGB pixel into a coarse colour bucket via HSV thresholds.
pub fn classify_color(rgb: [u8; 3]) -> ColorBucket {
    let (h, s, v) = rgb_to_hsv(rgb);

    // Achromatic first: low saturation → grey scale by value.
    if s < 0.18 {
        return match v {
            x if x < 0.22 => ColorBucket::Black,
            x if x > 0.80 => ColorBucket::White,
            _ => ColorBucket::Grey,
        };
    }
    // Very dark regardless of hue reads as black (eye pupils, etc.).
    if v < 0.18 {
        return ColorBucket::Black;
    }

    // Chromatic: bucket by hue (degrees).
    match h {
        h if !(15.0..345.0).contains(&h) => ColorBucket::Red,
        h if h < 45.0 => ColorBucket::Orange,
        h if h < 70.0 => ColorBucket::Yellow,
        h if h < 170.0 => ColorBucket::Green,
        h if h < 260.0 => ColorBucket::Blue,
        _ => ColorBucket::Other, // purples/magentas — rare for our assets
    }
}

/// sRGB [0,255] → HSV with hue in degrees [0,360), s/v in [0,1].
fn rgb_to_hsv(rgb: [u8; 3]) -> (f32, f32, f32) {
    let r = rgb[0] as f32 / 255.0;
    let g = rgb[1] as f32 / 255.0;
    let b = rgb[2] as f32 / 255.0;
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let delta = max - min;

    let mut h = if delta < f32::EPSILON {
        0.0
    } else if (max - r).abs() < f32::EPSILON {
        60.0 * (((g - b) / delta) % 6.0)
    } else if (max - g).abs() < f32::EPSILON {
        60.0 * (((b - r) / delta) + 2.0)
    } else {
        60.0 * (((r - g) / delta) + 4.0)
    };
    if h < 0.0 {
        h += 360.0;
    }
    let s = if max < f32::EPSILON { 0.0 } else { delta / max };
    (h, s, max)
}

// ── Chunk 2 — Texture sampler ─────────────────────────────────────────────────

/// Sample the base-colour texture at a UV coordinate, returning the sRGB pixel.
///
/// Uses nearest-texel sampling (sufficient for region clustering) and applies
/// the glTF convention that `V = 0` is the *top* of the image. UVs are wrapped
/// into `[0, 1)` so values slightly outside the range (or tiled UVs) still hit a
/// valid texel. Returns `[0, 0, 0]` for a zero-sized image.
pub fn sample_texture(image: &DynamicImage, uv: [f32; 2]) -> [u8; 3] {
    let (w, h) = image.dimensions();
    if w == 0 || h == 0 {
        return [0, 0, 0];
    }
    let u = wrap_unit(uv[0]);
    // glTF V is top-down; image rows are top-down too, so V maps directly.
    let v = wrap_unit(uv[1]);
    let x = ((u * w as f32) as u32).min(w - 1);
    let y = ((v * h as f32) as u32).min(h - 1);
    let px = image.get_pixel(x, y);
    [px[0], px[1], px[2]]
}

/// Wrap a coordinate into `[0, 1)`.
fn wrap_unit(t: f32) -> f32 {
    let frac = t - t.floor();
    if frac < 0.0 {
        frac + 1.0
    } else {
        frac
    }
}

// ── Chunk 3 — Per-vertex colour buckets ───────────────────────────────────────

/// Classify every vertex by the colour of the texture at its UV. The returned
/// vector is parallel to `uvs` (one bucket per vertex). Empty input → empty.
pub fn vertex_buckets(uvs: &[[f32; 2]], texture: &DynamicImage) -> Vec<ColorBucket> {
    uvs.iter()
        .map(|uv| classify_color(sample_texture(texture, *uv)))
        .collect()
}

// ── Chunk 4 — Spatial regions ─────────────────────────────────────────────────

/// A cluster of same-bucket vertices with its local-space bounding box.
#[derive(Debug, Clone, PartialEq)]
pub struct RegionCandidate {
    pub bucket: ColorBucket,
    pub count: usize,
    pub bbox_min: [f32; 3],
    pub bbox_max: [f32; 3],
}

impl RegionCandidate {
    /// Bounding-box centre.
    pub fn center(&self) -> [f32; 3] {
        [
            (self.bbox_min[0] + self.bbox_max[0]) * 0.5,
            (self.bbox_min[1] + self.bbox_max[1]) * 0.5,
            (self.bbox_min[2] + self.bbox_max[2]) * 0.5,
        ]
    }
}

/// Group vertices by colour bucket and compute a bounding box per group. Groups
/// whose vertex share is below `min_fraction` of the mesh are dropped (noise).
/// Output is sorted by vertex count, descending (largest region first).
pub fn spatial_regions(
    positions: &[[f32; 3]],
    buckets: &[ColorBucket],
    min_fraction: f32,
) -> Vec<RegionCandidate> {
    use std::collections::HashMap;
    let total = positions.len().min(buckets.len());
    if total == 0 {
        return Vec::new();
    }

    let mut acc: HashMap<ColorBucket, (usize, [f32; 3], [f32; 3])> = HashMap::new();
    for (pos, bucket) in positions.iter().zip(buckets).take(total) {
        let entry = acc
            .entry(*bucket)
            .or_insert((0, [f32::INFINITY; 3], [f32::NEG_INFINITY; 3]));
        entry.0 += 1;
        for ((mn, mx), p) in entry.1.iter_mut().zip(entry.2.iter_mut()).zip(pos.iter()) {
            *mn = mn.min(*p);
            *mx = mx.max(*p);
        }
    }

    let threshold = (total as f32 * min_fraction).ceil() as usize;
    let mut regions: Vec<RegionCandidate> = acc
        .into_iter()
        .filter(|(_, (count, _, _))| *count >= threshold.max(1))
        .map(|(bucket, (count, min, max))| RegionCandidate {
            bucket,
            count,
            bbox_min: min,
            bbox_max: max,
        })
        .collect();
    // Largest first; tie-break by bucket label for determinism.
    regions.sort_by(|a, b| {
        b.count
            .cmp(&a.count)
            .then_with(|| a.bucket.label().cmp(b.bucket.label()))
    });
    regions
}

// ── Chunk 5 — Semantic labelling ──────────────────────────────────────────────

/// Label a region with a semantic body-part role for the detected character.
///
/// Uses the region's colour bucket plus its normalised vertical position within
/// the whole mesh (`Y` is up for our assets) and whether it is the largest
/// region. Falls back to the uppercase colour name when no rule fires.
pub fn label_region(
    region: &RegionCandidate,
    overall_min: [f32; 3],
    overall_max: [f32; 3],
    character: CharacterType,
    is_largest: bool,
) -> String {
    let center = region.center();
    let span_y = overall_max[1] - overall_min[1];
    let norm_y = if span_y.abs() < f32::EPSILON {
        0.5
    } else {
        (center[1] - overall_min[1]) / span_y
    };
    let upper = norm_y >= 0.45;

    match character {
        CharacterType::Bird => match region.bucket {
            ColorBucket::Orange => {
                if upper {
                    "BEAK".to_string()
                } else {
                    "FOOT".to_string()
                }
            }
            ColorBucket::Black if upper => "EYE".to_string(),
            ColorBucket::Yellow | ColorBucket::White | ColorBucket::Grey if is_largest => {
                "BODY".to_string()
            }
            _ => region.bucket.label().to_uppercase(),
        },
        // Other archetypes: the largest region is the body; otherwise name the
        // colour. (Refined per-character as those pipelines are built.)
        _ => {
            if is_largest {
                "BODY".to_string()
            } else {
                region.bucket.label().to_uppercase()
            }
        }
    }
}

// ── Chunk 6 — Pipeline ────────────────────────────────────────────────────────

/// A visual part the AI can reason about: a semantic role, its dominant colour,
/// local-space bounding box, and vertex count.
#[derive(Debug, Clone, PartialEq)]
pub struct VisualPart {
    pub role: String,
    pub color: String,
    pub bbox_min: [f32; 3],
    pub bbox_max: [f32; 3],
    pub vertex_count: usize,
}

/// Minimum share of mesh vertices for a colour region to count as a part.
const MIN_REGION_FRACTION: f32 = 0.01;

/// Full pipeline: sample the texture per vertex, cluster by colour into spatial
/// regions, and label each region as a semantic part for `character`.
///
/// Returns empty when there is no geometry, no texture, or the UV count does not
/// match the vertex count (can't sample reliably).
pub fn analyze_mesh_parts(
    positions: &[[f32; 3]],
    uvs: &[[f32; 2]],
    texture: Option<&DynamicImage>,
    character: CharacterType,
) -> Vec<VisualPart> {
    if positions.is_empty() || positions.len() != uvs.len() {
        return Vec::new();
    }
    let Some(texture) = texture else {
        return Vec::new();
    };
    if texture.dimensions().0 == 0 || texture.dimensions().1 == 0 {
        return Vec::new();
    }

    let buckets = vertex_buckets(uvs, texture);
    let regions = spatial_regions(positions, &buckets, MIN_REGION_FRACTION);
    if regions.is_empty() {
        return Vec::new();
    }

    let (overall_min, overall_max) = overall_bbox(positions);
    regions
        .iter()
        .enumerate()
        .map(|(idx, region)| VisualPart {
            role: label_region(region, overall_min, overall_max, character, idx == 0),
            color: region.bucket.label().to_string(),
            bbox_min: region.bbox_min,
            bbox_max: region.bbox_max,
            vertex_count: region.count,
        })
        .collect()
}

fn overall_bbox(positions: &[[f32; 3]]) -> ([f32; 3], [f32; 3]) {
    let mut min = [f32::INFINITY; 3];
    let mut max = [f32::NEG_INFINITY; 3];
    for p in positions {
        for ((mn, mx), v) in min.iter_mut().zip(max.iter_mut()).zip(p.iter()) {
            *mn = mn.min(*v);
            *mx = mx.max(*v);
        }
    }
    (min, max)
}

// ── Tests ─────────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classify_primary_colors() {
        assert_eq!(classify_color([255, 230, 0]), ColorBucket::Yellow);
        assert_eq!(classify_color([255, 130, 0]), ColorBucket::Orange);
        assert_eq!(classify_color([230, 10, 10]), ColorBucket::Red);
        assert_eq!(classify_color([20, 120, 230]), ColorBucket::Blue);
        assert_eq!(classify_color([20, 180, 60]), ColorBucket::Green);
    }

    #[test]
    fn classify_achromatic_by_value() {
        assert_eq!(classify_color([250, 250, 250]), ColorBucket::White);
        assert_eq!(classify_color([10, 10, 10]), ColorBucket::Black);
        assert_eq!(classify_color([128, 128, 128]), ColorBucket::Grey);
    }

    #[test]
    fn rubber_duck_body_classifies_yellow() {
        // Sampled rubber-duck body tone.
        assert_eq!(classify_color([252, 209, 42]), ColorBucket::Yellow);
    }

    #[test]
    fn rubber_duck_bill_classifies_orange() {
        // Sampled rubber-duck bill tone.
        assert_eq!(classify_color([240, 138, 30]), ColorBucket::Orange);
    }

    #[test]
    fn very_dark_saturated_pixel_reads_black() {
        // Eye pupil: dark but slightly tinted.
        assert_eq!(classify_color([12, 10, 18]), ColorBucket::Black);
    }

    // ── Chunk 2 — Texture sampler ────────────────────────────────────────────

    use image::{Rgb, RgbImage};

    /// 2×2 image: top row red/green, bottom row blue/white.
    fn quad_image() -> DynamicImage {
        let mut img = RgbImage::new(2, 2);
        img.put_pixel(0, 0, Rgb([255, 0, 0])); // top-left  red
        img.put_pixel(1, 0, Rgb([0, 255, 0])); // top-right green
        img.put_pixel(0, 1, Rgb([0, 0, 255])); // bottom-left blue
        img.put_pixel(1, 1, Rgb([255, 255, 255])); // bottom-right white
        DynamicImage::ImageRgb8(img)
    }

    #[test]
    fn sample_hits_expected_texels() {
        let img = quad_image();
        // V=0 is the top row.
        assert_eq!(sample_texture(&img, [0.25, 0.25]), [255, 0, 0]); // top-left
        assert_eq!(sample_texture(&img, [0.75, 0.25]), [0, 255, 0]); // top-right
        assert_eq!(sample_texture(&img, [0.25, 0.75]), [0, 0, 255]); // bottom-left
        assert_eq!(sample_texture(&img, [0.75, 0.75]), [255, 255, 255]); // bottom-right
    }

    #[test]
    fn sample_wraps_out_of_range_uv() {
        let img = quad_image();
        // u = 1.25 wraps to 0.25 → top-left red at V=0.25.
        assert_eq!(sample_texture(&img, [1.25, 0.25]), [255, 0, 0]);
        // negative wraps too: -0.75 → 0.25.
        assert_eq!(sample_texture(&img, [-0.75, 0.25]), [255, 0, 0]);
    }

    #[test]
    fn sample_zero_sized_image_is_black() {
        let img = DynamicImage::ImageRgb8(RgbImage::new(0, 0));
        assert_eq!(sample_texture(&img, [0.5, 0.5]), [0, 0, 0]);
    }

    // ── Chunk 3 — Per-vertex buckets ─────────────────────────────────────────

    #[test]
    fn vertex_buckets_match_sampled_regions() {
        let img = quad_image();
        // 4 vertices, one in each texel region.
        let uvs = vec![[0.25, 0.25], [0.75, 0.25], [0.25, 0.75], [0.75, 0.75]];
        let buckets = vertex_buckets(&uvs, &img);
        assert_eq!(
            buckets,
            vec![
                ColorBucket::Red,
                ColorBucket::Green,
                ColorBucket::Blue,
                ColorBucket::White,
            ]
        );
    }

    #[test]
    fn vertex_buckets_empty_input() {
        let img = quad_image();
        assert!(vertex_buckets(&[], &img).is_empty());
    }

    // ── Chunk 4 — Spatial regions ────────────────────────────────────────────

    #[test]
    fn single_color_mesh_yields_one_region_global_bbox() {
        let positions = vec![[0.0, 0.0, 0.0], [2.0, 1.0, -1.0], [-1.0, 3.0, 0.5]];
        let buckets = vec![ColorBucket::Yellow; 3];
        let regions = spatial_regions(&positions, &buckets, 0.01);
        assert_eq!(regions.len(), 1);
        assert_eq!(regions[0].count, 3);
        assert_eq!(regions[0].bbox_min, [-1.0, 0.0, -1.0]);
        assert_eq!(regions[0].bbox_max, [2.0, 3.0, 0.5]);
    }

    #[test]
    fn two_clusters_get_tight_separate_bboxes() {
        // Yellow blob near origin, orange blob far +X.
        let positions = vec![
            [0.0, 0.0, 0.0],
            [0.1, 0.1, 0.0],
            [5.0, 0.0, 0.0],
            [5.2, 0.1, 0.0],
        ];
        let buckets = vec![
            ColorBucket::Yellow,
            ColorBucket::Yellow,
            ColorBucket::Orange,
            ColorBucket::Orange,
        ];
        let regions = spatial_regions(&positions, &buckets, 0.01);
        assert_eq!(regions.len(), 2);
        let yellow = regions
            .iter()
            .find(|r| r.bucket == ColorBucket::Yellow)
            .unwrap();
        let orange = regions
            .iter()
            .find(|r| r.bucket == ColorBucket::Orange)
            .unwrap();
        assert!(yellow.bbox_max[0] < 1.0, "yellow stays near origin");
        assert!(orange.bbox_min[0] > 4.0, "orange stays far +X");
    }

    #[test]
    fn below_threshold_regions_are_dropped() {
        // 9 yellow, 1 red → red is 10%, threshold 20% drops it.
        let mut positions = vec![[0.0, 0.0, 0.0]; 9];
        positions.push([1.0, 0.0, 0.0]);
        let mut buckets = vec![ColorBucket::Yellow; 9];
        buckets.push(ColorBucket::Red);
        let regions = spatial_regions(&positions, &buckets, 0.20);
        assert_eq!(regions.len(), 1);
        assert_eq!(regions[0].bucket, ColorBucket::Yellow);
    }

    #[test]
    fn regions_sorted_by_count_descending() {
        let positions = vec![[0.0; 3]; 5];
        let buckets = vec![
            ColorBucket::Orange,
            ColorBucket::Yellow,
            ColorBucket::Yellow,
            ColorBucket::Yellow,
            ColorBucket::Orange,
        ];
        let regions = spatial_regions(&positions, &buckets, 0.01);
        assert_eq!(regions[0].bucket, ColorBucket::Yellow); // 3 > 2
        assert_eq!(regions[0].count, 3);
        assert_eq!(regions[1].bucket, ColorBucket::Orange);
    }

    // ── Chunk 5 — Semantic labelling ─────────────────────────────────────────

    fn region(bucket: ColorBucket, count: usize, center_y: f32) -> RegionCandidate {
        RegionCandidate {
            bucket,
            count,
            bbox_min: [0.0, center_y - 0.1, 0.0],
            bbox_max: [0.0, center_y + 0.1, 0.0],
        }
    }

    #[test]
    fn bird_orange_upper_is_beak_lower_is_foot() {
        let (lo, hi) = ([0.0, 0.0, 0.0], [0.0, 10.0, 0.0]);
        let beak = region(ColorBucket::Orange, 50, 8.0); // high Y
        let foot = region(ColorBucket::Orange, 50, 1.0); // low Y
        assert_eq!(
            label_region(&beak, lo, hi, CharacterType::Bird, false),
            "BEAK"
        );
        assert_eq!(
            label_region(&foot, lo, hi, CharacterType::Bird, false),
            "FOOT"
        );
    }

    #[test]
    fn bird_black_upper_is_eye() {
        let (lo, hi) = ([0.0, 0.0, 0.0], [0.0, 10.0, 0.0]);
        let eye = region(ColorBucket::Black, 20, 8.0);
        assert_eq!(
            label_region(&eye, lo, hi, CharacterType::Bird, false),
            "EYE"
        );
    }

    #[test]
    fn bird_largest_yellow_is_body() {
        let (lo, hi) = ([0.0, 0.0, 0.0], [0.0, 10.0, 0.0]);
        let body = region(ColorBucket::Yellow, 2000, 5.0);
        assert_eq!(
            label_region(&body, lo, hi, CharacterType::Bird, true),
            "BODY"
        );
    }

    #[test]
    fn label_falls_back_to_colour_name() {
        let (lo, hi) = ([0.0, 0.0, 0.0], [0.0, 10.0, 0.0]);
        let blob = region(ColorBucket::Blue, 30, 5.0);
        assert_eq!(
            label_region(&blob, lo, hi, CharacterType::Bird, false),
            "BLUE"
        );
    }

    // ── Chunk 6 — Pipeline ───────────────────────────────────────────────────

    /// Build a tiny synthetic "duck": yellow body (bulk) + orange beak (top).
    /// Texture: left half yellow, right half orange. UVs place body verts left,
    /// beak verts right.
    fn duck_like() -> (Vec<[f32; 3]>, Vec<[f32; 2]>, DynamicImage) {
        let mut img = RgbImage::new(2, 1);
        img.put_pixel(0, 0, Rgb([252, 209, 42])); // yellow
        img.put_pixel(1, 0, Rgb([240, 138, 30])); // orange
        let texture = DynamicImage::ImageRgb8(img);

        let mut positions = Vec::new();
        let mut uvs = Vec::new();
        // 10 body verts low/mid, sampling the yellow texel (u=0.25).
        for i in 0..10 {
            positions.push([0.0, i as f32 * 0.3, 0.0]);
            uvs.push([0.25, 0.5]);
        }
        // 3 beak verts high up, sampling the orange texel (u=0.75).
        for _ in 0..3 {
            positions.push([0.0, 9.0, 1.0]);
            uvs.push([0.75, 0.5]);
        }
        (positions, uvs, texture)
    }

    #[test]
    fn pipeline_detects_duck_body_and_beak() {
        let (positions, uvs, texture) = duck_like();
        let parts = analyze_mesh_parts(&positions, &uvs, Some(&texture), CharacterType::Bird);
        let roles: Vec<&str> = parts.iter().map(|p| p.role.as_str()).collect();
        assert!(roles.contains(&"BODY"), "expected BODY, got {roles:?}");
        assert!(roles.contains(&"BEAK"), "expected BEAK, got {roles:?}");
        // Body is the largest → first.
        assert_eq!(parts[0].role, "BODY");
        assert_eq!(parts[0].color, "yellow");
    }

    #[test]
    fn pipeline_empty_without_texture() {
        let (positions, uvs, _) = duck_like();
        assert!(analyze_mesh_parts(&positions, &uvs, None, CharacterType::Bird).is_empty());
    }

    #[test]
    fn pipeline_empty_on_uv_count_mismatch() {
        let (positions, _, texture) = duck_like();
        let bad_uvs = vec![[0.25, 0.5]]; // wrong length
        assert!(
            analyze_mesh_parts(&positions, &bad_uvs, Some(&texture), CharacterType::Bird)
                .is_empty()
        );
    }

    #[test]
    fn pipeline_empty_on_no_geometry() {
        let texture = duck_like().2;
        assert!(analyze_mesh_parts(&[], &[], Some(&texture), CharacterType::Bird).is_empty());
    }
}
