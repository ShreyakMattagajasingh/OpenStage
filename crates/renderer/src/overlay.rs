//! CPU renderer for labelled region overlays shown to the assistant; no GPU needed, so it works headless and in tests.
//!
//! The renderer rasterises a triangle list with a z-buffer (flat shading, two-sided),
//! then draws text labels using a built-in 5x7 bitmap font.
//!
//! Text convention: every glyph has an advance of `6 * scale` pixels (5 columns plus
//! one blank column) and a height of `7 * scale`. [`text_size`] does not count the
//! trailing blank column, so `n` characters are `n * 6 * scale - scale` pixels wide.

use glam::{Mat4, Vec3, Vec4};
use image::{Rgb, RgbImage};

/// A text label pinned to a model-space point.
#[derive(Debug, Clone, PartialEq)]
pub struct OverlayLabel {
    pub text: String,
    /// Model-space anchor (projected with the same `mvp`).
    pub anchor: [f32; 3],
    /// Text / leader colour.
    pub color: [u8; 3],
}

/// A vertex after projection to pixel space (`z` is the NDC depth).
#[derive(Clone, Copy)]
struct ScreenVertex {
    x: f32,
    y: f32,
    z: f32,
}

fn project_vertex(mvp: Mat4, p: [f32; 3], width: u32, height: u32) -> Option<ScreenVertex> {
    let clip = mvp * Vec4::new(p[0], p[1], p[2], 1.0);
    if clip.w <= 1e-6 {
        return None;
    }
    let inv_w = 1.0 / clip.w;
    let (nx, ny, nz) = (clip.x * inv_w, clip.y * inv_w, clip.z * inv_w);
    Some(ScreenVertex {
        x: (nx * 0.5 + 0.5) * width as f32,
        y: (0.5 - ny * 0.5) * height as f32,
        z: nz,
    })
}

/// Project a model-space point to pixel coordinates (x right, y down), None if behind the camera.
pub fn project_to_pixel(mvp: Mat4, p: [f32; 3], width: u32, height: u32) -> Option<[f32; 2]> {
    project_vertex(mvp, p, width, height).map(|v| [v.x, v.y])
}

/// Rasterise `indices` (triangle list into `positions`) with a z-buffer.
///
/// `mvp` maps model space to clip space (smaller NDC z = nearer). Each triangle is
/// filled flat with the average of its three `vertex_colors`, shaded by
/// `0.35 + 0.65 * |dot(face_normal, -light_dir)|` (two-sided). Triangles with a vertex
/// behind the camera, or with out-of-range indices, are skipped. Uncovered pixels keep
/// `background`. Labels are drawn last.
#[allow(clippy::too_many_arguments)]
pub fn render_overlay(
    positions: &[[f32; 3]],
    indices: &[u32],
    vertex_colors: &[[u8; 3]],
    mvp: Mat4,
    light_dir: Vec3,
    width: u32,
    height: u32,
    background: [u8; 3],
    labels: &[OverlayLabel],
) -> RgbImage {
    let mut img = RgbImage::from_pixel(width, height, Rgb(background));
    if width == 0 || height == 0 {
        return img;
    }
    let mut zbuf = vec![f32::INFINITY; width as usize * height as usize];
    let to_light = -light_dir.normalize_or_zero();

    // Project every vertex once.
    let screen: Vec<Option<ScreenVertex>> = positions
        .iter()
        .map(|&p| project_vertex(mvp, p, width, height))
        .collect();

    for tri in indices.chunks_exact(3) {
        let (i0, i1, i2) = (tri[0] as usize, tri[1] as usize, tri[2] as usize);
        let (Some(Some(a)), Some(Some(b)), Some(Some(c))) =
            (screen.get(i0), screen.get(i1), screen.get(i2))
        else {
            continue;
        };
        let (Some(c0), Some(c1), Some(c2)) = (
            vertex_colors.get(i0),
            vertex_colors.get(i1),
            vertex_colors.get(i2),
        ) else {
            continue;
        };

        let p0 = Vec3::from(positions[i0]);
        let p1 = Vec3::from(positions[i1]);
        let p2 = Vec3::from(positions[i2]);
        let normal = (p1 - p0).cross(p2 - p0).normalize_or_zero();
        let shade = 0.35 + 0.65 * normal.dot(to_light).abs();
        let mut rgb = [0u8; 3];
        for (k, out) in rgb.iter_mut().enumerate() {
            let avg = (c0[k] as f32 + c1[k] as f32 + c2[k] as f32) / 3.0;
            *out = (avg * shade).round().clamp(0.0, 255.0) as u8;
        }

        fill_triangle(&mut img, &mut zbuf, [*a, *b, *c], Rgb(rgb));
    }

    draw_labels(&mut img, mvp, labels);
    img
}

/// Edge-function rasteriser over pixel centres with a z-test (smaller z wins).
fn fill_triangle(img: &mut RgbImage, zbuf: &mut [f32], v: [ScreenVertex; 3], color: Rgb<u8>) {
    let (width, height) = (img.width() as i32, img.height() as i32);
    let area = (v[1].x - v[0].x) * (v[2].y - v[0].y) - (v[1].y - v[0].y) * (v[2].x - v[0].x);
    if !area.is_finite() || area.abs() < 1e-12 {
        return;
    }
    let min_x = v.iter().map(|p| p.x).fold(f32::INFINITY, f32::min);
    let max_x = v.iter().map(|p| p.x).fold(f32::NEG_INFINITY, f32::max);
    let min_y = v.iter().map(|p| p.y).fold(f32::INFINITY, f32::min);
    let max_y = v.iter().map(|p| p.y).fold(f32::NEG_INFINITY, f32::max);
    if !(min_x.is_finite() && max_x.is_finite() && min_y.is_finite() && max_y.is_finite()) {
        return;
    }
    let x0 = (min_x.floor() as i64).clamp(0, width as i64 - 1) as i32;
    let x1 = (max_x.ceil() as i64).clamp(0, width as i64 - 1) as i32;
    let y0 = (min_y.floor() as i64).clamp(0, height as i64 - 1) as i32;
    let y1 = (max_y.ceil() as i64).clamp(0, height as i64 - 1) as i32;
    let inv_area = 1.0 / area;

    for y in y0..=y1 {
        let py = y as f32 + 0.5;
        for x in x0..=x1 {
            let px = x as f32 + 0.5;
            // Barycentric weights (normalised by signed area, so winding does not matter).
            let w0 = ((v[1].x - px) * (v[2].y - py) - (v[1].y - py) * (v[2].x - px)) * inv_area;
            let w1 = ((v[2].x - px) * (v[0].y - py) - (v[2].y - py) * (v[0].x - px)) * inv_area;
            let w2 = 1.0 - w0 - w1;
            if w0 < 0.0 || w1 < 0.0 || w2 < 0.0 {
                continue;
            }
            let z = w0 * v[0].z + w1 * v[1].z + w2 * v[2].z;
            let idx = y as usize * width as usize + x as usize;
            if z < zbuf[idx] {
                zbuf[idx] = z;
                img.put_pixel(x as u32, y as u32, color);
            }
        }
    }
}

/// Bounds-checked pixel write.
fn put(img: &mut RgbImage, x: i32, y: i32, color: [u8; 3]) {
    if x >= 0 && y >= 0 && (x as u32) < img.width() && (y as u32) < img.height() {
        img.put_pixel(x as u32, y as u32, Rgb(color));
    }
}

fn fill_rect(img: &mut RgbImage, x: i32, y: i32, w: i32, h: i32, color: [u8; 3]) {
    for yy in y..y + h {
        for xx in x..x + w {
            put(img, xx, yy, color);
        }
    }
}

/// 5x7 glyph rows (bit 4 = leftmost column). Lowercase maps to uppercase.
fn glyph(c: char) -> [u8; 7] {
    match c.to_ascii_uppercase() {
        'A' => [
            0b01110, 0b10001, 0b10001, 0b11111, 0b10001, 0b10001, 0b10001,
        ],
        'B' => [
            0b11110, 0b10001, 0b10001, 0b11110, 0b10001, 0b10001, 0b11110,
        ],
        'C' => [
            0b01110, 0b10001, 0b10000, 0b10000, 0b10000, 0b10001, 0b01110,
        ],
        'D' => [
            0b11110, 0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b11110,
        ],
        'E' => [
            0b11111, 0b10000, 0b10000, 0b11110, 0b10000, 0b10000, 0b11111,
        ],
        'F' => [
            0b11111, 0b10000, 0b10000, 0b11110, 0b10000, 0b10000, 0b10000,
        ],
        'G' => [
            0b01110, 0b10001, 0b10000, 0b10111, 0b10001, 0b10001, 0b01111,
        ],
        'H' => [
            0b10001, 0b10001, 0b10001, 0b11111, 0b10001, 0b10001, 0b10001,
        ],
        'I' => [
            0b01110, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b01110,
        ],
        'J' => [
            0b00111, 0b00010, 0b00010, 0b00010, 0b00010, 0b10010, 0b01100,
        ],
        'K' => [
            0b10001, 0b10010, 0b10100, 0b11000, 0b10100, 0b10010, 0b10001,
        ],
        'L' => [
            0b10000, 0b10000, 0b10000, 0b10000, 0b10000, 0b10000, 0b11111,
        ],
        'M' => [
            0b10001, 0b11011, 0b10101, 0b10101, 0b10001, 0b10001, 0b10001,
        ],
        'N' => [
            0b10001, 0b11001, 0b10101, 0b10011, 0b10001, 0b10001, 0b10001,
        ],
        'O' => [
            0b01110, 0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01110,
        ],
        'P' => [
            0b11110, 0b10001, 0b10001, 0b11110, 0b10000, 0b10000, 0b10000,
        ],
        'Q' => [
            0b01110, 0b10001, 0b10001, 0b10001, 0b10101, 0b10010, 0b01101,
        ],
        'R' => [
            0b11110, 0b10001, 0b10001, 0b11110, 0b10100, 0b10010, 0b10001,
        ],
        'S' => [
            0b01111, 0b10000, 0b10000, 0b01110, 0b00001, 0b00001, 0b11110,
        ],
        'T' => [
            0b11111, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100,
        ],
        'U' => [
            0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01110,
        ],
        'V' => [
            0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01010, 0b00100,
        ],
        'W' => [
            0b10001, 0b10001, 0b10001, 0b10101, 0b10101, 0b11011, 0b10001,
        ],
        'X' => [
            0b10001, 0b10001, 0b01010, 0b00100, 0b01010, 0b10001, 0b10001,
        ],
        'Y' => [
            0b10001, 0b10001, 0b01010, 0b00100, 0b00100, 0b00100, 0b00100,
        ],
        'Z' => [
            0b11111, 0b00001, 0b00010, 0b00100, 0b01000, 0b10000, 0b11111,
        ],
        '0' => [
            0b01110, 0b10001, 0b10011, 0b10101, 0b11001, 0b10001, 0b01110,
        ],
        '1' => [
            0b00100, 0b01100, 0b00100, 0b00100, 0b00100, 0b00100, 0b01110,
        ],
        '2' => [
            0b01110, 0b10001, 0b00001, 0b00010, 0b00100, 0b01000, 0b11111,
        ],
        '3' => [
            0b11110, 0b00001, 0b00001, 0b01110, 0b00001, 0b00001, 0b11110,
        ],
        '4' => [
            0b00010, 0b00110, 0b01010, 0b10010, 0b11111, 0b00010, 0b00010,
        ],
        '5' => [
            0b11111, 0b10000, 0b11110, 0b00001, 0b00001, 0b10001, 0b01110,
        ],
        '6' => [
            0b00110, 0b01000, 0b10000, 0b11110, 0b10001, 0b10001, 0b01110,
        ],
        '7' => [
            0b11111, 0b00001, 0b00010, 0b00100, 0b01000, 0b01000, 0b01000,
        ],
        '8' => [
            0b01110, 0b10001, 0b10001, 0b01110, 0b10001, 0b10001, 0b01110,
        ],
        '9' => [
            0b01110, 0b10001, 0b10001, 0b01111, 0b00001, 0b00010, 0b01100,
        ],
        ' ' => [0; 7],
        '_' => [0, 0, 0, 0, 0, 0, 0b11111],
        '-' => [0, 0, 0, 0b11111, 0, 0, 0],
        '.' => [0, 0, 0, 0, 0, 0b01100, 0b01100],
        ',' => [0, 0, 0, 0, 0b01100, 0b00100, 0b01000],
        ':' => [0, 0b01100, 0b01100, 0, 0b01100, 0b01100, 0],
        '#' => [
            0b01010, 0b01010, 0b11111, 0b01010, 0b11111, 0b01010, 0b01010,
        ],
        '(' => [
            0b00010, 0b00100, 0b01000, 0b01000, 0b01000, 0b00100, 0b00010,
        ],
        ')' => [
            0b01000, 0b00100, 0b00010, 0b00010, 0b00010, 0b00100, 0b01000,
        ],
        '/' => [
            0b00001, 0b00001, 0b00010, 0b00100, 0b01000, 0b10000, 0b10000,
        ],
        '+' => [0, 0b00100, 0b00100, 0b11111, 0b00100, 0b00100, 0],
        '=' => [0, 0, 0b11111, 0, 0b11111, 0, 0],
        '%' => [
            0b11001, 0b11001, 0b00010, 0b00100, 0b01000, 0b10011, 0b10011,
        ],
        '?' => [0b01110, 0b10001, 0b00001, 0b00010, 0b00100, 0, 0b00100],
        '!' => [0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0, 0b00100],
        '\'' => [0b00100, 0b00100, 0b01000, 0, 0, 0, 0],
        // Unknown: small box.
        _ => [
            0b11111, 0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b11111,
        ],
    }
}

/// Draw text with a built-in 5x7 bitmap font at integer `scale` (each font pixel becomes
/// scale x scale), top-left at (x, y); clipped to the image. Lowercase letters render as
/// uppercase; unknown chars render as a small box.
pub fn draw_text(img: &mut RgbImage, x: i32, y: i32, text: &str, scale: u32, color: [u8; 3]) {
    let s = scale as i32;
    if s == 0 {
        return;
    }
    let mut pen_x = x;
    for ch in text.chars() {
        let rows = glyph(ch);
        for (ry, bits) in rows.iter().enumerate() {
            for cx in 0..5 {
                if bits & (0b10000 >> cx) != 0 {
                    fill_rect(img, pen_x + cx * s, y + ry as i32 * s, s, s, color);
                }
            }
        }
        pen_x += 6 * s;
    }
}

/// Width/height in pixels of `text` at `scale`: glyph advance is `6 * scale`, the trailing
/// blank column is not counted (so `n` chars are `6 * n * scale - scale` wide), height is
/// `7 * scale`. Empty text has width 0.
pub fn text_size(text: &str, scale: u32) -> (u32, u32) {
    let n = text.chars().count() as u32;
    let w = if n == 0 { 0 } else { n * 6 * scale - scale };
    (w, 7 * scale)
}

/// Draw one label: a 3x3 dot (label colour with a 1px black ring) at the projected anchor,
/// and the text at scale 2 in a box (filled rgb(20,20,20), 1px border in the label colour,
/// 3px padding) placed just above-right of the anchor and shifted to stay inside the image.
/// Labels whose anchor is behind the camera are skipped.
pub fn draw_label(img: &mut RgbImage, mvp: Mat4, label: &OverlayLabel) {
    const SCALE: u32 = 2;
    const PAD: i32 = 3;
    let Some([fx, fy]) = project_to_pixel(mvp, label.anchor, img.width(), img.height()) else {
        return;
    };
    if !fx.is_finite() || !fy.is_finite() {
        return;
    }
    let ax = fx.floor() as i32;
    let ay = fy.floor() as i32;

    let (tw, th) = text_size(&label.text, SCALE);
    let bw = tw as i32 + 2 * PAD + 2;
    let bh = th as i32 + 2 * PAD + 2;
    let (iw, ih) = (img.width() as i32, img.height() as i32);
    let bx = (ax + 4).min(iw - bw).max(0);
    let by = (ay - 4 - bh).min(ih - bh).max(0);

    fill_rect(img, bx, by, bw, bh, label.color);
    fill_rect(img, bx + 1, by + 1, bw - 2, bh - 2, [20, 20, 20]);
    draw_text(
        img,
        bx + 1 + PAD,
        by + 1 + PAD,
        &label.text,
        SCALE,
        label.color,
    );

    // Anchor dot: 3x3 label colour inside a 1px black ring.
    fill_rect(img, ax - 2, ay - 2, 5, 5, [0, 0, 0]);
    fill_rect(img, ax - 1, ay - 1, 3, 3, label.color);
}

/// Draw several labels so their boxes don't overlap: each box tries spots
/// around its anchor (above-right, below-right, above-left, below-left,
/// then further up / down) and takes the first free one; a thin line joins
/// a moved box to its anchor. Dots are drawn last so they stay visible.
pub fn draw_labels(img: &mut RgbImage, mvp: Mat4, labels: &[OverlayLabel]) {
    const SCALE: u32 = 2;
    const PAD: i32 = 3;
    let (iw, ih) = (img.width() as i32, img.height() as i32);
    let mut placed: Vec<(i32, i32, i32, i32)> = Vec::new();
    let mut anchors: Vec<(i32, i32, [u8; 3])> = Vec::new();
    for label in labels {
        let Some([fx, fy]) = project_to_pixel(mvp, label.anchor, img.width(), img.height()) else {
            continue;
        };
        if !fx.is_finite() || !fy.is_finite() {
            continue;
        }
        let (ax, ay) = (fx.floor() as i32, fy.floor() as i32);
        let (tw, th) = text_size(&label.text, SCALE);
        let bw = tw as i32 + 2 * PAD + 2;
        let bh = th as i32 + 2 * PAD + 2;
        let clamp = |x: i32, y: i32| (x.min(iw - bw).max(0), y.min(ih - bh).max(0));
        let mut candidates = vec![
            clamp(ax + 4, ay - 4 - bh),
            clamp(ax + 4, ay + 4),
            clamp(ax - 4 - bw, ay - 4 - bh),
            clamp(ax - 4 - bw, ay + 4),
        ];
        for step in 1..12 {
            candidates.push(clamp(ax + 4, ay - 4 - bh - step * (bh + 2)));
            candidates.push(clamp(ax + 4, ay + 4 + step * (bh + 2)));
            candidates.push(clamp(ax - 4 - bw, ay - 4 - bh - step * (bh + 2)));
            candidates.push(clamp(ax - 4 - bw, ay + 4 + step * (bh + 2)));
        }
        let overlaps = |(x, y): (i32, i32)| {
            placed
                .iter()
                .any(|&(px, py, pw, ph)| x < px + pw && px < x + bw && y < py + ph && py < y + bh)
        };
        let (bx, by) = candidates
            .iter()
            .copied()
            .find(|c| !overlaps(*c))
            .unwrap_or(candidates[0]);
        // Leader line from the anchor to the nearest box corner.
        let cx = if ax < bx { bx } else { bx + bw - 1 };
        let cy = if ay < by { by } else { by + bh - 1 };
        draw_line(img, ax, ay, cx, cy, label.color);
        fill_rect(img, bx, by, bw, bh, label.color);
        fill_rect(img, bx + 1, by + 1, bw - 2, bh - 2, [20, 20, 20]);
        draw_text(
            img,
            bx + 1 + PAD,
            by + 1 + PAD,
            &label.text,
            SCALE,
            label.color,
        );
        placed.push((bx, by, bw, bh));
        anchors.push((ax, ay, label.color));
    }
    for (ax, ay, color) in anchors {
        fill_rect(img, ax - 2, ay - 2, 5, 5, [0, 0, 0]);
        fill_rect(img, ax - 1, ay - 1, 3, 3, color);
    }
}

/// 1 px line (DDA), clipped to the image.
fn draw_line(img: &mut RgbImage, x0: i32, y0: i32, x1: i32, y1: i32, color: [u8; 3]) {
    let steps = (x1 - x0).abs().max((y1 - y0).abs()).max(1);
    for i in 0..=steps {
        let x = x0 + (x1 - x0) * i / steps;
        let y = y0 + (y1 - y0) * i / steps;
        if x >= 0 && y >= 0 && (x as u32) < img.width() && (y as u32) < img.height() {
            img.put_pixel(x as u32, y as u32, image::Rgb(color));
        }
    }
}

/// A palette of `n` clearly distinct saturated colours (deterministic; the first 12 are
/// hand-picked, beyond that hues are cycled with alternating value).
pub fn distinct_colors(n: usize) -> Vec<[u8; 3]> {
    const BASE: [[u8; 3]; 12] = [
        [230, 25, 25],   // red
        [30, 80, 230],   // blue
        [30, 180, 60],   // green
        [255, 140, 0],   // orange
        [140, 40, 190],  // purple
        [0, 200, 220],   // cyan
        [240, 30, 200],  // magenta
        [250, 230, 20],  // yellow
        [140, 80, 30],   // brown
        [255, 150, 180], // pink
        [150, 230, 30],  // lime
        [0, 128, 128],   // teal
    ];
    (0..n)
        .map(|i| {
            if i < BASE.len() {
                BASE[i]
            } else {
                let k = (i - BASE.len()) as f32;
                // Golden-ratio hue stepping; alternate value for extra separation.
                let hue = (k * 0.618_034 + 0.08).fract();
                let v = if (i - BASE.len()) & 1 == 0 { 0.95 } else { 0.7 };
                hsv_to_rgb(hue, 0.9, v)
            }
        })
        .collect()
}

fn hsv_to_rgb(h: f32, s: f32, v: f32) -> [u8; 3] {
    let h6 = h.rem_euclid(1.0) * 6.0;
    let sector = h6.floor();
    let f = h6 - sector;
    let (p, q, t) = (v * (1.0 - s), v * (1.0 - s * f), v * (1.0 - s * (1.0 - f)));
    let (r, g, b) = match sector as u32 {
        0 => (v, t, p),
        1 => (q, v, p),
        2 => (p, v, t),
        3 => (p, q, v),
        4 => (t, p, v),
        _ => (v, p, q),
    };
    [
        (r * 255.0).round() as u8,
        (g * 255.0).round() as u8,
        (b * 255.0).round() as u8,
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crowded_labels_do_not_overlap() {
        let mut img = RgbImage::from_pixel(200, 200, image::Rgb([0, 0, 0]));
        let mvp = Mat4::IDENTITY;
        let labels: Vec<OverlayLabel> = (0..4)
            .map(|i| OverlayLabel {
                text: format!("REGION_{i}"),
                anchor: [0.01 * i as f32, 0.0, 0.5],
                color: [255, 0, 0],
            })
            .collect();
        draw_labels(&mut img, mvp, &labels);
        // Count text boxes by their red top border rows: four separate boxes
        // means at least four distinct rows/columns of border start.
        let red_rows = (0..200)
            .filter(|&y| {
                (0..200)
                    .filter(|&x| img.get_pixel(x, y).0 == [255, 0, 0])
                    .count()
                    > 40
            })
            .count();
        assert!(red_rows >= 8, "{red_rows} border rows");
    }

    const BG: [u8; 3] = [10, 20, 30];

    fn tri_positions(z: f32) -> Vec<[f32; 3]> {
        vec![[-0.8, -0.8, z], [0.8, -0.8, z], [0.0, 0.8, z]]
    }

    #[test]
    fn single_triangle_covers_center() {
        let img = render_overlay(
            &tri_positions(0.0),
            &[0, 1, 2],
            &[[200, 100, 50]; 3],
            Mat4::IDENTITY,
            Vec3::new(0.0, 0.0, -1.0),
            64,
            64,
            BG,
            &[],
        );
        assert_eq!(img.get_pixel(32, 32).0, [200, 100, 50]);
        for (x, y) in [(0, 0), (63, 0), (0, 63), (63, 63)] {
            assert_eq!(img.get_pixel(x, y).0, BG);
        }
    }

    #[test]
    fn shading_is_two_sided_and_dims_grazing_light() {
        let pos = tri_positions(0.0);
        let render = |idx: [u32; 3], light: Vec3| {
            render_overlay(
                &pos,
                &idx,
                &[[200, 100, 50]; 3],
                Mat4::IDENTITY,
                light,
                64,
                64,
                BG,
                &[],
            )
        };
        // Reversed winding (back face) with light from +z side still fully lit.
        let back = render([0, 2, 1], Vec3::new(0.0, 0.0, -1.0));
        assert_eq!(back.get_pixel(32, 32).0, [200, 100, 50]);
        // Light perpendicular to the normal: only the 0.35 ambient term.
        let grazing = render([0, 1, 2], Vec3::new(1.0, 0.0, 0.0));
        assert_eq!(grazing.get_pixel(32, 32).0, [70, 35, 18]);
    }

    #[test]
    fn nearer_triangle_wins_regardless_of_order() {
        let mut pos = tri_positions(0.2); // near
        pos.extend(tri_positions(0.6)); // far
        let colors = [
            [255, 0, 0],
            [255, 0, 0],
            [255, 0, 0],
            [0, 0, 255],
            [0, 0, 255],
            [0, 0, 255],
        ];
        let light = Vec3::new(0.0, 0.0, -1.0);
        for idx in [[0u32, 1, 2, 3, 4, 5], [3, 4, 5, 0, 1, 2]] {
            let img = render_overlay(&pos, &idx, &colors, Mat4::IDENTITY, light, 64, 64, BG, &[]);
            assert_eq!(img.get_pixel(32, 32).0, [255, 0, 0]);
        }
    }

    #[test]
    fn skips_bad_indices_and_behind_camera() {
        let pos = tri_positions(0.0);
        let img = render_overlay(
            &pos,
            &[0, 1, 9],
            &[[255, 255, 255]; 3],
            Mat4::IDENTITY,
            Vec3::Z,
            16,
            16,
            BG,
            &[],
        );
        assert!(img.pixels().all(|p| p.0 == BG));
    }

    #[test]
    fn project_origin_to_center_ortho() {
        let p = project_to_pixel(Mat4::IDENTITY, [0.0, 0.0, 0.0], 100, 50).unwrap();
        assert!((p[0] - 50.0).abs() < 1e-4 && (p[1] - 25.0).abs() < 1e-4);
        // +y is up, so it maps to a smaller pixel y.
        let up = project_to_pixel(Mat4::IDENTITY, [0.0, 0.5, 0.0], 100, 50).unwrap();
        assert!(up[1] < 25.0);
    }

    #[test]
    fn project_behind_camera_is_none() {
        let proj = Mat4::perspective_rh(1.0, 1.0, 0.1, 100.0);
        let view = Mat4::look_at_rh(Vec3::new(0.0, 0.0, 5.0), Vec3::ZERO, Vec3::Y);
        let mvp = proj * view;
        let front = project_to_pixel(mvp, [0.0, 0.0, 0.0], 100, 100).unwrap();
        assert!((front[0] - 50.0).abs() < 1e-3 && (front[1] - 50.0).abs() < 1e-3);
        assert!(project_to_pixel(mvp, [0.0, 0.0, 10.0], 100, 100).is_none());
    }

    #[test]
    fn text_size_convention() {
        assert_eq!(text_size("AB", 2), (2 * 6 * 2 - 2, 14));
        assert_eq!(text_size("", 3), (0, 21));
        assert_eq!(text_size("A", 1), (5, 7));
    }

    #[test]
    fn draw_text_changes_pixels_and_clips() {
        let mut img = RgbImage::from_pixel(40, 20, Rgb(BG));
        draw_text(&mut img, 2, 2, "Ab-1", 2, [255, 255, 255]);
        assert!(img.pixels().any(|p| p.0 == [255, 255, 255]));
        // Lowercase renders like uppercase.
        let mut a = RgbImage::from_pixel(20, 10, Rgb(BG));
        let mut b = a.clone();
        draw_text(&mut a, 0, 0, "q", 1, [1, 2, 3]);
        draw_text(&mut b, 0, 0, "Q", 1, [1, 2, 3]);
        assert_eq!(a, b);
        // Fully off-screen / partially clipped text must not panic.
        draw_text(&mut img, -50, -50, "HELLO", 3, [1, 1, 1]);
        draw_text(&mut img, 35, 15, "HELLO", 3, [1, 1, 1]);
        draw_text(&mut img, 0, 0, "\u{1F600}", 1, [9, 9, 9]);
    }

    #[test]
    fn label_at_corner_stays_inside() {
        let label = OverlayLabel {
            text: "ARM_L".into(),
            anchor: [-1.0, 1.0, 0.0], // top-left corner of the image
            color: [255, 0, 0],
        };
        let mut img = RgbImage::from_pixel(120, 80, Rgb(BG));
        draw_label(&mut img, Mat4::IDENTITY, &label);
        let (tw, th) = text_size(&label.text, 2);
        let (bw, bh) = (tw + 8, th + 8);
        // Box is clamped to the top-left; its far corner is the border colour,
        // and the pixel diagonally past it is untouched.
        assert_eq!(img.get_pixel(bw - 1, bh - 1).0, [255, 0, 0]);
        assert_eq!(img.get_pixel(bw, bh).0, BG);
        assert_eq!(img.get_pixel(bw / 2, 0).0, [255, 0, 0]);

        // Bottom-right corner too.
        let mut img = RgbImage::from_pixel(120, 80, Rgb(BG));
        let br = OverlayLabel {
            anchor: [1.0, -1.0, 0.0],
            ..label.clone()
        };
        draw_label(&mut img, Mat4::IDENTITY, &br);
        assert_eq!(img.get_pixel(120 - bw, 80 - bh).0, [255, 0, 0]);
    }

    #[test]
    fn label_behind_camera_is_skipped() {
        let proj = Mat4::perspective_rh(1.0, 1.0, 0.1, 100.0);
        let view = Mat4::look_at_rh(Vec3::new(0.0, 0.0, 5.0), Vec3::ZERO, Vec3::Y);
        let label = OverlayLabel {
            text: "X".into(),
            anchor: [0.0, 0.0, 10.0],
            color: [255, 0, 0],
        };
        let mut img = RgbImage::from_pixel(50, 50, Rgb(BG));
        draw_label(&mut img, proj * view, &label);
        assert!(img.pixels().all(|p| p.0 == BG));
    }

    #[test]
    fn render_draws_labels() {
        let label = OverlayLabel {
            text: "A".into(),
            anchor: [0.0, 0.0, 0.0],
            color: [0, 255, 0],
        };
        let img = render_overlay(&[], &[], &[], Mat4::IDENTITY, Vec3::Z, 64, 64, BG, &[label]);
        assert_eq!(img.get_pixel(32, 32).0, [0, 255, 0]);
    }

    #[test]
    fn distinct_colors_palette() {
        let c = distinct_colors(20);
        assert_eq!(c.len(), 20);
        for i in 0..12 {
            for j in (i + 1)..12 {
                assert_ne!(c[i], c[j]);
            }
        }
        assert_eq!(distinct_colors(20), c);
        assert!(distinct_colors(0).is_empty());
    }
}
