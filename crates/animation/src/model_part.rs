//! Rigid parts of a loaded model.
//!
//! The GLB loader bakes every static mesh node's world transform into the
//! vertices, so the whole model lives in one "model space". A [`ModelPart`]
//! records where each mesh node's vertices ended up and how they were baked,
//! so that motion can move one part at a time and export can write edits back
//! into the node-local accessors.
//!
//! The bake/unbake helpers live here (not in the loader) so the loader and the
//! exporter compute bit-identical values: export compares an edited vertex
//! against `bake_position(original)` to decide whether it changed.

use std::ops::Range;

use glam::{Mat3, Mat4, Vec3};
use serde::{Deserialize, Serialize};

/// One primitive's slice of the merged vertex buffer, with the glTF accessors
/// its attributes were read from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PrimitiveSpan {
    /// glTF accessor index of the primitive's `POSITION`.
    pub position_accessor: usize,
    /// glTF accessor index of `NORMAL`; `None` when the loader computed normals.
    pub normal_accessor: Option<usize>,
    /// First vertex of this primitive in the merged vertex buffer.
    pub vertex_start: usize,
    /// Number of vertices (equals the accessor's `count`).
    pub vertex_count: usize,
}

impl PrimitiveSpan {
    pub fn vertex_range(&self) -> Range<usize> {
        self.vertex_start..self.vertex_start + self.vertex_count
    }
}

/// One mesh node of the model (a mesh used by several nodes is one part per
/// node).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelPart {
    /// Unique, human-meaningful name (e.g. `blades_0`).
    pub name: String,
    /// glTF node index; `None` only for a mesh no scene node references.
    pub node: Option<usize>,
    /// glTF mesh index.
    pub mesh: usize,
    /// Vertices of this part in the merged vertex buffer.
    pub vertex_range: Range<usize>,
    /// The transform baked into the vertices (node world matrix). Identity for
    /// skinned meshes, whose node transform glTF ignores.
    pub world: Mat4,
    /// Whether the part is skinned (its vertices follow the skeleton, so
    /// rigid part motion and node animation don't apply).
    pub skinned: bool,
    /// Model-space bounding box of the baked vertices.
    pub bounds_min: Vec3,
    pub bounds_max: Vec3,
    pub primitives: Vec<PrimitiveSpan>,
}

impl ModelPart {
    /// Model-space bounding-box centre: the pivot for part rotation.
    pub fn center(&self) -> Vec3 {
        (self.bounds_min + self.bounds_max) * 0.5
    }

    /// Node-local position → model space.
    pub fn bake_position(&self, p: [f32; 3]) -> [f32; 3] {
        bake_position(&self.world, p)
    }

    /// Node-local normal → model space (unit length).
    pub fn bake_normal(&self, n: [f32; 3]) -> [f32; 3] {
        bake_normal(&self.world, n)
    }

    /// Model-space position → node-local.
    pub fn unbake_position(&self, p: [f32; 3]) -> [f32; 3] {
        if self.world == Mat4::IDENTITY {
            return p;
        }
        self.world.inverse().transform_point3(Vec3::from(p)).into()
    }

    /// Model-space normal → node-local (unit length).
    pub fn unbake_normal(&self, n: [f32; 3]) -> [f32; 3] {
        if self.world == Mat4::IDENTITY {
            return n;
        }
        // The inverse of the normal matrix inverse(transpose(M)) is transpose(M).
        let back = Mat3::from_mat4(self.world).transpose() * Vec3::from(n);
        back.normalize_or_zero().into()
    }
}

/// Apply a baked world transform to a position. Identity passes the value
/// through bit-for-bit.
pub fn bake_position(world: &Mat4, p: [f32; 3]) -> [f32; 3] {
    if *world == Mat4::IDENTITY {
        return p;
    }
    world.transform_point3(Vec3::from(p)).into()
}

/// Apply a baked world transform to a normal with the inverse-transpose and
/// renormalise. Identity passes the value through bit-for-bit.
pub fn bake_normal(world: &Mat4, n: [f32; 3]) -> [f32; 3] {
    if *world == Mat4::IDENTITY {
        return n;
    }
    let normal_matrix = Mat3::from_mat4(*world).inverse().transpose();
    (normal_matrix * Vec3::from(n)).normalize_or_zero().into()
}

#[cfg(test)]
mod tests {
    use super::*;
    use glam::Quat;

    fn part(world: Mat4) -> ModelPart {
        ModelPart {
            name: "p".into(),
            node: Some(0),
            mesh: 0,
            vertex_range: 0..0,
            world,
            skinned: false,
            bounds_min: Vec3::new(-1.0, 0.0, 2.0),
            bounds_max: Vec3::new(1.0, 4.0, 2.0),
            primitives: Vec::new(),
        }
    }

    #[test]
    fn identity_passes_values_through_exactly() {
        let p = part(Mat4::IDENTITY);
        let v = [-0.0, f32::MIN_POSITIVE, 3.5];
        assert_eq!(p.bake_position(v).map(f32::to_bits), v.map(f32::to_bits));
        assert_eq!(p.bake_normal(v).map(f32::to_bits), v.map(f32::to_bits));
        assert_eq!(p.unbake_position(v).map(f32::to_bits), v.map(f32::to_bits));
    }

    #[test]
    fn bake_and_unbake_round_trip() {
        let world = Mat4::from_scale_rotation_translation(
            Vec3::new(2.0, 1.0, 0.5),
            Quat::from_rotation_y(0.7),
            Vec3::new(1.0, 2.0, 3.0),
        );
        let p = part(world);
        let local = [0.3, -1.2, 4.0];
        let back = p.unbake_position(p.bake_position(local));
        for axis in 0..3 {
            assert!((back[axis] - local[axis]).abs() < 1e-5);
        }
        let n = Vec3::new(0.2, 0.9, -0.3).normalize().to_array();
        let back = p.unbake_normal(p.bake_normal(n));
        for axis in 0..3 {
            assert!((back[axis] - n[axis]).abs() < 1e-5);
        }
    }

    #[test]
    fn normals_use_the_inverse_transpose() {
        // Squash Y: a 45° slope's normal must tilt towards Y, not away.
        let p = part(Mat4::from_scale(Vec3::new(1.0, 0.5, 1.0)));
        let n = Vec3::from(p.bake_normal(Vec3::new(1.0, 1.0, 0.0).normalize().into()));
        let expected = Vec3::new(1.0, 2.0, 0.0).normalize();
        assert!(n.abs_diff_eq(expected, 1e-5), "{n}");
    }

    #[test]
    fn center_is_the_bounding_box_midpoint() {
        assert_eq!(part(Mat4::IDENTITY).center(), Vec3::new(0.0, 2.0, 2.0));
    }
}
