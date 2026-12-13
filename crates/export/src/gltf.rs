//! GLB export of a sculpted model.
//!
//! The export patches vertex positions inside the *original* file, so
//! everything else (materials, textures, skeleton, skin weights, animations)
//! survives untouched. Normals are not recomputed.
//!
//! Vertex order matches the renderer's loader: every triangle primitive of
//! every mesh, in document order.

use std::collections::HashSet;

use serde_json::Value;
use thiserror::Error;

const GLB_MAGIC: u32 = 0x4654_6C67; // "glTF"
const CHUNK_JSON: u32 = 0x4E4F_534A;
const CHUNK_BIN: u32 = 0x004E_4942;
const COMPONENT_F32: u64 = 5126;
const MODE_TRIANGLES: u64 = 4;

#[derive(Debug, Error, PartialEq, Eq)]
pub enum GlbExportError {
    #[error("the source model is not a binary .glb file")]
    NotGlb,
    #[error("malformed GLB: {0}")]
    Malformed(String),
    #[error("cannot export this GLB: {0}")]
    Unsupported(String),
    #[error("vertex count differs: the file has {file}, the edited mesh has {edited}")]
    VertexCountMismatch { file: usize, edited: usize },
}

pub type Result<T> = std::result::Result<T, GlbExportError>;

/// Return a copy of `source` whose vertex positions are replaced by
/// `positions`. Only vertices that actually moved are rewritten.
pub fn patch_glb_positions(source: &[u8], positions: &[[f32; 3]]) -> Result<Vec<u8>> {
    let (mut json, bin) = split_glb(source)?;
    if json["buffers"][0].get("uri").is_some() {
        return Err(GlbExportError::Unsupported(
            "vertex data lives outside the GLB".into(),
        ));
    }

    let mut patched = bin.to_vec();
    let mut touched: HashSet<usize> = HashSet::new();
    let mut next_vertex = 0usize;

    for accessor_index in position_accessors(&json)? {
        let layout = AccessorLayout::read(&json, accessor_index)?;
        for i in 0..layout.count {
            let offset = layout.offset + i * layout.stride;
            // Compare against the untouched source, so that two primitives
            // sharing one accessor don't undo each other's edits.
            let original = read_vec3(bin, offset)?;
            if let Some(edited) = positions.get(next_vertex) {
                if edited.map(f32::to_bits) != original.map(f32::to_bits) {
                    write_vec3(&mut patched, offset, *edited)?;
                    touched.insert(accessor_index);
                }
            }
            next_vertex += 1;
        }
    }

    if next_vertex != positions.len() {
        return Err(GlbExportError::VertexCountMismatch {
            file: next_vertex,
            edited: positions.len(),
        });
    }

    // glTF requires accurate min/max on POSITION accessors.
    for accessor_index in touched {
        let layout = AccessorLayout::read(&json, accessor_index)?;
        let mut min = [f32::INFINITY; 3];
        let mut max = [f32::NEG_INFINITY; 3];
        for i in 0..layout.count {
            let p = read_vec3(&patched, layout.offset + i * layout.stride)?;
            for axis in 0..3 {
                min[axis] = min[axis].min(p[axis]);
                max[axis] = max[axis].max(p[axis]);
            }
        }
        json["accessors"][accessor_index]["min"] = serde_json::json!(min);
        json["accessors"][accessor_index]["max"] = serde_json::json!(max);
    }

    join_glb(&json, &patched)
}

/// POSITION accessor index of every triangle primitive, in loader order.
fn position_accessors(json: &Value) -> Result<Vec<usize>> {
    let mut out = Vec::new();
    for mesh in json["meshes"].as_array().into_iter().flatten() {
        for primitive in mesh["primitives"].as_array().into_iter().flatten() {
            if primitive["mode"].as_u64().unwrap_or(MODE_TRIANGLES) != MODE_TRIANGLES {
                continue;
            }
            let index = primitive["attributes"]["POSITION"]
                .as_u64()
                .ok_or_else(|| GlbExportError::Malformed("primitive has no POSITION".into()))?;
            out.push(index as usize);
        }
    }
    Ok(out)
}

struct AccessorLayout {
    offset: usize,
    stride: usize,
    count: usize,
}

impl AccessorLayout {
    fn read(json: &Value, index: usize) -> Result<Self> {
        let accessor = &json["accessors"][index];
        if accessor["componentType"].as_u64() != Some(COMPONENT_F32)
            || accessor["type"].as_str() != Some("VEC3")
        {
            return Err(GlbExportError::Unsupported(
                "positions are not stored as float VEC3".into(),
            ));
        }
        if accessor.get("sparse").is_some() {
            return Err(GlbExportError::Unsupported("sparse positions".into()));
        }
        let view_index = accessor["bufferView"]
            .as_u64()
            .ok_or_else(|| GlbExportError::Unsupported("compressed positions".into()))?;
        let view = &json["bufferViews"][view_index as usize];
        if view["buffer"].as_u64() != Some(0) {
            return Err(GlbExportError::Unsupported(
                "positions are outside the GLB buffer".into(),
            ));
        }
        let field = |v: &Value| v.as_u64().unwrap_or(0) as usize;
        Ok(Self {
            offset: field(&view["byteOffset"]) + field(&accessor["byteOffset"]),
            stride: view["byteStride"].as_u64().unwrap_or(12) as usize,
            count: field(&accessor["count"]),
        })
    }
}

fn read_u32(bytes: &[u8], offset: usize) -> Result<u32> {
    bytes
        .get(offset..offset + 4)
        .map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
        .ok_or_else(|| GlbExportError::Malformed("unexpected end of file".into()))
}

fn read_vec3(bin: &[u8], offset: usize) -> Result<[f32; 3]> {
    let mut out = [0.0; 3];
    for (axis, value) in out.iter_mut().enumerate() {
        *value = f32::from_bits(read_u32(bin, offset + axis * 4)?);
    }
    Ok(out)
}

fn write_vec3(bin: &mut [u8], offset: usize, value: [f32; 3]) -> Result<()> {
    let slot = bin
        .get_mut(offset..offset + 12)
        .ok_or_else(|| GlbExportError::Malformed("accessor is out of bounds".into()))?;
    for (chunk, component) in slot.chunks_exact_mut(4).zip(value) {
        chunk.copy_from_slice(&component.to_le_bytes());
    }
    Ok(())
}

/// Split a GLB into its parsed JSON chunk and binary chunk.
fn split_glb(source: &[u8]) -> Result<(Value, &[u8])> {
    if source.len() < 12 || read_u32(source, 0)? != GLB_MAGIC {
        return Err(GlbExportError::NotGlb);
    }
    let mut json = None;
    let mut bin: &[u8] = &[];
    let mut offset = 12;
    while offset + 8 <= source.len() {
        let length = read_u32(source, offset)? as usize;
        let kind = read_u32(source, offset + 4)?;
        let data = source
            .get(offset + 8..offset + 8 + length)
            .ok_or_else(|| GlbExportError::Malformed("chunk is truncated".into()))?;
        match kind {
            CHUNK_JSON => {
                json = Some(
                    serde_json::from_slice(data)
                        .map_err(|e| GlbExportError::Malformed(e.to_string()))?,
                );
            }
            CHUNK_BIN => bin = data,
            _ => {}
        }
        offset += 8 + length;
    }
    let json = json.ok_or_else(|| GlbExportError::Malformed("no JSON chunk".into()))?;
    Ok((json, bin))
}

fn join_glb(json: &Value, bin: &[u8]) -> Result<Vec<u8>> {
    let mut json_bytes =
        serde_json::to_vec(json).map_err(|e| GlbExportError::Malformed(e.to_string()))?;
    while !json_bytes.len().is_multiple_of(4) {
        json_bytes.push(b' ');
    }
    let mut bin = bin.to_vec();
    while !bin.len().is_multiple_of(4) {
        bin.push(0);
    }

    let total = 12 + 8 + json_bytes.len() + 8 + bin.len();
    let mut out = Vec::with_capacity(total);
    out.extend_from_slice(&GLB_MAGIC.to_le_bytes());
    out.extend_from_slice(&2u32.to_le_bytes());
    out.extend_from_slice(&(total as u32).to_le_bytes());
    for (kind, data) in [(CHUNK_JSON, &json_bytes), (CHUNK_BIN, &bin)] {
        out.extend_from_slice(&(data.len() as u32).to_le_bytes());
        out.extend_from_slice(&kind.to_le_bytes());
        out.extend_from_slice(data);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn floats(values: &[f32]) -> Vec<u8> {
        values.iter().flat_map(|v| v.to_le_bytes()).collect()
    }

    /// One mesh of `primitives` triangle primitives, all sharing one
    /// interleaved position+extra buffer (stride 16).
    fn fixture(primitives: usize) -> Vec<u8> {
        let mut bin = Vec::new();
        for (p, extra) in [
            ([0.0, 0.0, 0.0], 11.0),
            ([1.0, 0.0, 0.0], 22.0),
            ([0.0, 1.0, 0.0], 33.0),
        ] {
            bin.extend(floats(&p));
            bin.extend(floats(&[extra]));
        }
        let primitive = serde_json::json!({ "attributes": { "POSITION": 0 } });
        let json = serde_json::json!({
            "asset": { "version": "2.0" },
            "buffers": [{ "byteLength": bin.len() }],
            "bufferViews": [{ "buffer": 0, "byteLength": bin.len(), "byteStride": 16 }],
            "accessors": [{
                "bufferView": 0, "componentType": 5126, "count": 3, "type": "VEC3",
                "min": [0.0, 0.0, 0.0], "max": [1.0, 1.0, 0.0]
            }],
            "materials": [{ "name": "keep me" }],
            "meshes": [{ "primitives": vec![primitive; primitives] }]
        });
        join_glb(&json, &bin).unwrap()
    }

    const ORIGINAL: [[f32; 3]; 3] = [[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]];

    #[test]
    fn moved_vertex_is_written_and_everything_else_is_kept() {
        let mut edited = ORIGINAL;
        edited[1] = [3.0, -2.0, 0.5];
        let out = patch_glb_positions(&fixture(1), &edited).unwrap();

        let (json, bin) = split_glb(&out).unwrap();
        assert_eq!(read_vec3(bin, 16).unwrap(), [3.0, -2.0, 0.5]);
        assert_eq!(read_vec3(bin, 0).unwrap(), [0.0, 0.0, 0.0]);
        // The interleaved neighbour attribute survives.
        assert_eq!(f32::from_bits(read_u32(bin, 28).unwrap()), 22.0);
        assert_eq!(json["materials"][0]["name"], "keep me");
        assert_eq!(
            json["accessors"][0]["min"],
            serde_json::json!([0.0, -2.0, 0.0])
        );
        assert_eq!(
            json["accessors"][0]["max"],
            serde_json::json!([3.0, 1.0, 0.5])
        );
        assert_eq!(read_u32(&out, 8).unwrap() as usize, out.len());
    }

    #[test]
    fn shared_accessor_keeps_the_edit_from_either_copy() {
        for edited_copy in [0, 1] {
            let mut edited = [ORIGINAL, ORIGINAL].concat();
            edited[edited_copy * 3 + 2] = [0.0, 5.0, 0.0];
            let out = patch_glb_positions(&fixture(2), &edited).unwrap();
            let (_, bin) = split_glb(&out).unwrap();
            assert_eq!(read_vec3(bin, 32).unwrap(), [0.0, 5.0, 0.0]);
        }
    }

    #[test]
    fn wrong_vertex_count_is_rejected() {
        assert_eq!(
            patch_glb_positions(&fixture(1), &ORIGINAL[..2]),
            Err(GlbExportError::VertexCountMismatch { file: 3, edited: 2 })
        );
    }

    #[test]
    fn non_glb_input_is_rejected() {
        assert_eq!(
            patch_glb_positions(b"{\"asset\":{}}", &[]),
            Err(GlbExportError::NotGlb)
        );
    }
}
