//! Mesh data and GPU buffers.

use bytemuck::{Pod, Zeroable};
use glam::Vec3;
use wgpu::util::DeviceExt;

#[repr(C)]
#[derive(Copy, Clone, Debug, Pod, Zeroable)]
pub struct Vertex {
    pub pos: [f32; 3],
    pub normal: [f32; 3],
    pub uv: [f32; 2],
    pub joints: [u32; 4],
    pub weights: [f32; 4],
}

/// Axis-aligned bounding box in mesh-local space (before any model matrix).
#[derive(Debug, Clone, Copy)]
pub struct Aabb {
    pub min: Vec3,
    pub max: Vec3,
}

impl Aabb {
    pub fn from_vertices(verts: &[Vertex]) -> Self {
        // Degenerate fallback for an empty mesh — collapses to origin.
        if verts.is_empty() {
            return Self {
                min: Vec3::ZERO,
                max: Vec3::ZERO,
            };
        }
        let mut min = Vec3::splat(f32::INFINITY);
        let mut max = Vec3::splat(f32::NEG_INFINITY);
        for v in verts {
            let p = Vec3::from(v.pos);
            min = min.min(p);
            max = max.max(p);
        }
        Self { min, max }
    }

    pub fn center(&self) -> Vec3 {
        (self.min + self.max) * 0.5
    }
    pub fn size(&self) -> Vec3 {
        self.max - self.min
    }
    pub fn longest_axis(&self) -> f32 {
        let s = self.size();
        s.x.max(s.y).max(s.z)
    }
}

impl Vertex {
    pub const fn new(pos: [f32; 3], normal: [f32; 3], uv: [f32; 2]) -> Self {
        Self::skinned(pos, normal, uv, [0, 0, 0, 0], [1.0, 0.0, 0.0, 0.0])
    }

    pub const fn skinned(
        pos: [f32; 3],
        normal: [f32; 3],
        uv: [f32; 2],
        joints: [u32; 4],
        weights: [f32; 4],
    ) -> Self {
        Self {
            pos,
            normal,
            uv,
            joints,
            weights,
        }
    }

    pub fn layout() -> wgpu::VertexBufferLayout<'static> {
        const ATTRS: [wgpu::VertexAttribute; 5] = wgpu::vertex_attr_array![
            0 => Float32x3, // pos
            1 => Float32x3, // normal
            2 => Float32x2, // uv
            3 => Uint32x4,  // joints
            4 => Float32x4, // weights
        ];
        wgpu::VertexBufferLayout {
            array_stride: std::mem::size_of::<Vertex>() as wgpu::BufferAddress,
            step_mode: wgpu::VertexStepMode::Vertex,
            attributes: &ATTRS,
        }
    }
}

/// Extract just the positions from a vertex array (Stage 36 — CPU-side mesh
/// editing keeps positions separately so they can be picked and dragged).
pub fn positions_of(vertices: &[Vertex]) -> Vec<[f32; 3]> {
    vertices.iter().map(|v| v.pos).collect()
}

/// Overwrite the `pos` field of each vertex from `positions`. Returns `false`
/// (no mutation) when the lengths differ. Pure so it can be unit-tested without
/// a GPU device; `Mesh::update_positions` wraps the buffer upload around it.
pub fn patch_positions(vertices: &mut [Vertex], positions: &[[f32; 3]]) -> bool {
    if positions.len() != vertices.len() {
        return false;
    }
    for (v, p) in vertices.iter_mut().zip(positions) {
        v.pos = *p;
    }
    true
}

/// Overwrite each vertex's `joints` / `weights`. Returns `false` (no
/// mutation) when a length differs.
pub fn patch_skin(vertices: &mut [Vertex], joints: &[[u32; 4]], weights: &[[f32; 4]]) -> bool {
    if joints.len() != vertices.len() || weights.len() != vertices.len() {
        return false;
    }
    for ((v, j), w) in vertices.iter_mut().zip(joints).zip(weights) {
        v.joints = *j;
        v.weights = *w;
    }
    true
}

pub struct Mesh {
    pub vbuf: wgpu::Buffer,
    pub ibuf: wgpu::Buffer,
    pub index_count: u32,
    pub is_skinned: bool,
    /// Static model whose vertices carry rigid-part palette slots
    /// (`joints = [part + 1, 0, 0, 0]`). When a skinning palette is supplied
    /// with such a mesh, the scene renderer skins it so parts can move.
    pub rigid_parts: bool,
    /// Local-space bounding box. Used by callers to fit/center the mesh into
    /// the scene without baking a normalization transform into the geometry.
    pub bbox: Aabb,
    /// CPU copy of the vertices, retained so Mesh Edit mode can patch positions
    /// and re-upload (Stage 36). Empty for meshes built before this was added.
    cpu_vertices: Vec<Vertex>,
}

impl Mesh {
    pub fn from_data(
        device: &wgpu::Device,
        label: &str,
        vertices: &[Vertex],
        indices: &[u32],
        is_skinned: bool,
    ) -> Self {
        let vbuf = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some(&format!("{label}.vbuf")),
            contents: bytemuck::cast_slice(vertices),
            // COPY_DST so Mesh Edit mode can re-upload patched positions.
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
        });
        let ibuf = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some(&format!("{label}.ibuf")),
            contents: bytemuck::cast_slice(indices),
            usage: wgpu::BufferUsages::INDEX,
        });
        let bbox = Aabb::from_vertices(vertices);
        Self {
            vbuf,
            ibuf,
            index_count: indices.len() as u32,
            is_skinned,
            rigid_parts: false,
            bbox,
            cpu_vertices: vertices.to_vec(),
        }
    }

    /// Patch vertex positions and re-upload the vertex buffer to the GPU.
    /// `positions` must contain one entry per vertex; returns `false` (no-op)
    /// on a length mismatch. Recomputes the bounding box from the new positions.
    pub fn update_positions(&mut self, queue: &wgpu::Queue, positions: &[[f32; 3]]) -> bool {
        if !patch_positions(&mut self.cpu_vertices, positions) {
            return false;
        }
        queue.write_buffer(&self.vbuf, 0, bytemuck::cast_slice(&self.cpu_vertices));
        self.bbox = Aabb::from_vertices(&self.cpu_vertices);
        true
    }

    /// Like [`update_positions`](Self::update_positions), also replacing the
    /// normals (one per vertex; returns `false` on a length mismatch).
    pub fn update_positions_and_normals(
        &mut self,
        queue: &wgpu::Queue,
        positions: &[[f32; 3]],
        normals: &[[f32; 3]],
    ) -> bool {
        if normals.len() != self.cpu_vertices.len() {
            return false;
        }
        if !patch_positions(&mut self.cpu_vertices, positions) {
            return false;
        }
        for (v, n) in self.cpu_vertices.iter_mut().zip(normals) {
            v.normal = *n;
        }
        queue.write_buffer(&self.vbuf, 0, bytemuck::cast_slice(&self.cpu_vertices));
        self.bbox = Aabb::from_vertices(&self.cpu_vertices);
        true
    }

    /// Replace every vertex's skin influences (palette slots + weights) and
    /// re-upload. Returns `false` (no-op) on a length mismatch.
    pub fn update_skin(
        &mut self,
        queue: &wgpu::Queue,
        joints: &[[u32; 4]],
        weights: &[[f32; 4]],
    ) -> bool {
        if !patch_skin(&mut self.cpu_vertices, joints, weights) {
            return false;
        }
        queue.write_buffer(&self.vbuf, 0, bytemuck::cast_slice(&self.cpu_vertices));
        true
    }

    /// Axis-aligned cube of edge `size`, centered at origin. Per-face normals
    /// (24 vertices total — corners are NOT shared across faces, so each face
    /// gets a flat normal).
    pub fn cube(device: &wgpu::Device, size: f32) -> Self {
        let h = size * 0.5;

        // Per-face vertex order: bottom-left, bottom-right, top-right, top-left,
        // CCW when viewed from outside (front face for `FrontFace::Ccw`).
        // UVs map each face to [0..1]^2 — same order: BL(0,1), BR(1,1), TR(1,0), TL(0,0).
        let v = [
            // +X face
            Vertex::new([h, -h, h], [1.0, 0.0, 0.0], [0.0, 1.0]),
            Vertex::new([h, -h, -h], [1.0, 0.0, 0.0], [1.0, 1.0]),
            Vertex::new([h, h, -h], [1.0, 0.0, 0.0], [1.0, 0.0]),
            Vertex::new([h, h, h], [1.0, 0.0, 0.0], [0.0, 0.0]),
            // -X face
            Vertex::new([-h, -h, -h], [-1.0, 0.0, 0.0], [0.0, 1.0]),
            Vertex::new([-h, -h, h], [-1.0, 0.0, 0.0], [1.0, 1.0]),
            Vertex::new([-h, h, h], [-1.0, 0.0, 0.0], [1.0, 0.0]),
            Vertex::new([-h, h, -h], [-1.0, 0.0, 0.0], [0.0, 0.0]),
            // +Y face (top)
            Vertex::new([-h, h, h], [0.0, 1.0, 0.0], [0.0, 1.0]),
            Vertex::new([h, h, h], [0.0, 1.0, 0.0], [1.0, 1.0]),
            Vertex::new([h, h, -h], [0.0, 1.0, 0.0], [1.0, 0.0]),
            Vertex::new([-h, h, -h], [0.0, 1.0, 0.0], [0.0, 0.0]),
            // -Y face (bottom)
            Vertex::new([-h, -h, -h], [0.0, -1.0, 0.0], [0.0, 1.0]),
            Vertex::new([h, -h, -h], [0.0, -1.0, 0.0], [1.0, 1.0]),
            Vertex::new([h, -h, h], [0.0, -1.0, 0.0], [1.0, 0.0]),
            Vertex::new([-h, -h, h], [0.0, -1.0, 0.0], [0.0, 0.0]),
            // +Z face (front)
            Vertex::new([-h, -h, h], [0.0, 0.0, 1.0], [0.0, 1.0]),
            Vertex::new([h, -h, h], [0.0, 0.0, 1.0], [1.0, 1.0]),
            Vertex::new([h, h, h], [0.0, 0.0, 1.0], [1.0, 0.0]),
            Vertex::new([-h, h, h], [0.0, 0.0, 1.0], [0.0, 0.0]),
            // -Z face (back)
            Vertex::new([h, -h, -h], [0.0, 0.0, -1.0], [0.0, 1.0]),
            Vertex::new([-h, -h, -h], [0.0, 0.0, -1.0], [1.0, 1.0]),
            Vertex::new([-h, h, -h], [0.0, 0.0, -1.0], [1.0, 0.0]),
            Vertex::new([h, h, -h], [0.0, 0.0, -1.0], [0.0, 0.0]),
        ];

        // Two triangles per face: (0,1,2) and (0,2,3) — CCW from outside.
        let mut indices: Vec<u32> = Vec::with_capacity(36);
        for face in 0..6u32 {
            let b = face * 4;
            indices.extend_from_slice(&[b, b + 1, b + 2, b, b + 2, b + 3]);
        }

        Self::from_data(device, "cube", &v, &indices, false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn positions_of_extracts_pos_in_order() {
        let verts = [
            Vertex::new([1.0, 2.0, 3.0], [0.0, 1.0, 0.0], [0.0, 0.0]),
            Vertex::new([4.0, 5.0, 6.0], [0.0, 1.0, 0.0], [0.0, 0.0]),
        ];
        assert_eq!(positions_of(&verts), vec![[1.0, 2.0, 3.0], [4.0, 5.0, 6.0]]);
    }

    #[test]
    fn patch_positions_updates_in_place() {
        let mut verts = [
            Vertex::new([0.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0]),
            Vertex::new([0.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0]),
        ];
        assert!(patch_positions(
            &mut verts,
            &[[7.0, 8.0, 9.0], [1.0, 1.0, 1.0]]
        ));
        assert_eq!(verts[0].pos, [7.0, 8.0, 9.0]);
        assert_eq!(verts[1].pos, [1.0, 1.0, 1.0]);
        // Other attributes are untouched.
        assert_eq!(verts[0].normal, [0.0, 1.0, 0.0]);
    }

    #[test]
    fn patch_positions_rejects_length_mismatch() {
        let mut verts = [Vertex::new([0.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0])];
        assert!(!patch_positions(
            &mut verts,
            &[[1.0, 1.0, 1.0], [2.0, 2.0, 2.0]]
        ));
        // Unchanged on rejection.
        assert_eq!(verts[0].pos, [0.0, 0.0, 0.0]);
    }
}
