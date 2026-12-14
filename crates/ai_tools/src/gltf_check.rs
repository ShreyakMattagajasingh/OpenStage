//! Content validation of downloaded models with the `gltf` crate. Nothing is
//! executed; the bytes are only parsed as data.

use std::path::Path;

use serde::Serialize;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ModelFormat {
    Glb,
    Gltf,
}

impl ModelFormat {
    pub fn extension(self) -> &'static str {
        match self {
            ModelFormat::Glb => "glb",
            ModelFormat::Gltf => "gltf",
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum ModelError {
    #[error("not a glTF/GLB file: {0}")]
    NotGltf(String),
    #[error("invalid glTF: {0}")]
    Invalid(String),
    #[error("the model requires unsupported glTF extensions: {0}")]
    UnsupportedExtensions(String),
}

/// Counts shown to the model/user after import.
#[derive(Debug, Clone, Default, Serialize, PartialEq)]
pub struct ModelSummary {
    pub meshes: usize,
    pub nodes: usize,
    pub materials: usize,
    pub animations: usize,
    pub skins: usize,
    pub triangles: u64,
}

/// Result of inspecting the main file (before any external file is loaded).
#[derive(Debug, Clone)]
pub struct ModelCheck {
    pub format: ModelFormat,
    /// Non-`data:` URIs of buffers and images, exactly as written in the file.
    pub external_uris: Vec<String>,
    pub summary: ModelSummary,
}

/// Required extensions the app cannot decode.
const UNSUPPORTED: &[&str] = &[
    "KHR_draco_mesh_compression",
    "EXT_meshopt_compression",
    "KHR_texture_basisu",
    "EXT_texture_webp",
];

/// Decide GLB vs glTF-JSON from the first bytes. HTML, images, zip files and
/// everything else is rejected.
pub fn sniff(bytes: &[u8]) -> Result<ModelFormat, ModelError> {
    if bytes.len() >= 12 && &bytes[0..4] == b"glTF" {
        return Ok(ModelFormat::Glb);
    }
    let first = bytes
        .iter()
        .find(|b| !b.is_ascii_whitespace() && **b != 0xEF && **b != 0xBB && **b != 0xBF);
    if first == Some(&b'{') {
        return Ok(ModelFormat::Gltf);
    }
    let head: String = bytes
        .iter()
        .take(16)
        .map(|b| {
            if b.is_ascii_graphic() {
                *b as char
            } else {
                '.'
            }
        })
        .collect();
    Err(ModelError::NotGltf(format!(
        "content starts with {head:?}; expected a GLB header or a glTF JSON document"
    )))
}

/// Parse the main file and list what it references.
pub fn inspect(bytes: &[u8]) -> Result<ModelCheck, ModelError> {
    let format = sniff(bytes)?;
    let parsed = gltf::Gltf::from_slice(bytes).map_err(|e| {
        let msg = e.to_string();
        if msg.contains("Unsupported extension") {
            ModelError::UnsupportedExtensions(msg)
        } else {
            ModelError::Invalid(msg)
        }
    })?;
    let doc = &parsed.document;

    let bad: Vec<&str> = doc
        .extensions_required()
        .filter(|e| UNSUPPORTED.contains(e))
        .collect();
    if !bad.is_empty() {
        return Err(ModelError::UnsupportedExtensions(bad.join(", ")));
    }

    let mut external_uris = Vec::new();
    for b in doc.buffers() {
        if let gltf::buffer::Source::Uri(u) = b.source() {
            if !u.starts_with("data:") {
                external_uris.push(u.to_string());
            }
        }
    }
    for i in doc.images() {
        if let gltf::image::Source::Uri { uri, .. } = i.source() {
            if !uri.starts_with("data:") {
                external_uris.push(uri.to_string());
            }
        }
    }
    external_uris.sort();
    external_uris.dedup();

    let mut triangles = 0u64;
    for mesh in doc.meshes() {
        for prim in mesh.primitives() {
            if prim.mode() == gltf::mesh::Mode::Triangles {
                let n = prim
                    .indices()
                    .map(|a| a.count())
                    .or_else(|| prim.get(&gltf::Semantic::Positions).map(|a| a.count()))
                    .unwrap_or(0);
                triangles += (n / 3) as u64;
            }
        }
    }
    let summary = ModelSummary {
        meshes: doc.meshes().count(),
        nodes: doc.nodes().count(),
        materials: doc.materials().count(),
        animations: doc.animations().count(),
        skins: doc.skins().count(),
        triangles,
    };
    if summary.meshes == 0 {
        return Err(ModelError::Invalid("the file contains no meshes".into()));
    }
    Ok(ModelCheck {
        format,
        external_uris,
        summary,
    })
}

/// Full load of the staged files (buffers and images decoded). This is the
/// final gate before a model enters the library.
pub fn validate_files(main: &Path) -> Result<(), ModelError> {
    gltf::import(main)
        .map(|_| ())
        .map_err(|e| ModelError::Invalid(e.to_string()))
}

#[doc(hidden)]
pub mod fixtures {
    //! Test support (also used by other crates' tests; not part of the API).
    //! Hand-built glTF assets for tests (one triangle).

    use base64::Engine;

    /// positions of one triangle, as raw little-endian f32.
    pub fn triangle_bin() -> Vec<u8> {
        let verts: [f32; 9] = [0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0];
        verts.iter().flat_map(|f| f.to_le_bytes()).collect()
    }

    pub fn gltf_json(buffer_uri: &str, image_uri: Option<&str>) -> String {
        let images = match image_uri {
            Some(u) => format!(
                r#","images":[{{"uri":"{u}"}}],"textures":[{{"source":0}}],"materials":[{{"pbrMetallicRoughness":{{"baseColorTexture":{{"index":0}}}}}}]"#
            ),
            None => String::new(),
        };
        let prim_mat = if image_uri.is_some() {
            r#","material":0"#
        } else {
            ""
        };
        format!(
            r#"{{"asset":{{"version":"2.0"}},"scene":0,"scenes":[{{"nodes":[0]}}],"nodes":[{{"mesh":0}}],
"meshes":[{{"primitives":[{{"attributes":{{"POSITION":0}}{prim_mat}}}]}}],
"accessors":[{{"bufferView":0,"componentType":5126,"count":3,"type":"VEC3","min":[0,0,0],"max":[1,1,0]}}],
"bufferViews":[{{"buffer":0,"byteLength":36}}],
"buffers":[{{"uri":"{buffer_uri}","byteLength":36}}]{images}}}"#
        )
    }

    fn crc32(data: &[u8]) -> u32 {
        let mut crc = 0xFFFF_FFFFu32;
        for &b in data {
            crc ^= b as u32;
            for _ in 0..8 {
                crc = if crc & 1 != 0 {
                    (crc >> 1) ^ 0xEDB8_8320
                } else {
                    crc >> 1
                };
            }
        }
        !crc
    }

    fn chunk(kind: &[u8; 4], data: &[u8]) -> Vec<u8> {
        let mut out = (data.len() as u32).to_be_bytes().to_vec();
        let mut body = kind.to_vec();
        body.extend_from_slice(data);
        out.extend_from_slice(&body);
        out.extend_from_slice(&crc32(&body).to_be_bytes());
        out
    }

    /// A valid 1x1 RGBA PNG built by hand (stored deflate block).
    pub fn png_1x1() -> Vec<u8> {
        let mut ihdr = Vec::new();
        ihdr.extend_from_slice(&1u32.to_be_bytes());
        ihdr.extend_from_slice(&1u32.to_be_bytes());
        ihdr.extend_from_slice(&[8, 6, 0, 0, 0]);
        let raw = [0u8, 255, 0, 0, 255]; // filter byte + RGBA
        let mut z = vec![
            0x78,
            0x01,
            0x01,
            raw.len() as u8,
            0,
            !(raw.len() as u8),
            0xFF,
        ];
        z.extend_from_slice(&raw);
        let (mut a, mut b) = (1u32, 0u32);
        for &x in &raw {
            a = (a + x as u32) % 65521;
            b = (b + a) % 65521;
        }
        z.extend_from_slice(&((b << 16) | a).to_be_bytes());
        let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
        png.extend(chunk(b"IHDR", &ihdr));
        png.extend(chunk(b"IDAT", &z));
        png.extend(chunk(b"IEND", &[]));
        png
    }

    /// Self-contained .gltf with the buffer as a data URI.
    pub fn gltf_embedded() -> Vec<u8> {
        let b64 = base64::engine::general_purpose::STANDARD.encode(triangle_bin());
        gltf_json(&format!("data:application/octet-stream;base64,{b64}"), None).into_bytes()
    }

    /// A valid binary GLB with one triangle.
    pub fn glb() -> Vec<u8> {
        let mut json = gltf_json_glb().into_bytes();
        while json.len() % 4 != 0 {
            json.push(b' ');
        }
        let mut bin = triangle_bin();
        while bin.len() % 4 != 0 {
            bin.push(0);
        }
        let total = 12 + 8 + json.len() + 8 + bin.len();
        let mut out = Vec::new();
        out.extend_from_slice(b"glTF");
        out.extend_from_slice(&2u32.to_le_bytes());
        out.extend_from_slice(&(total as u32).to_le_bytes());
        out.extend_from_slice(&(json.len() as u32).to_le_bytes());
        out.extend_from_slice(b"JSON");
        out.extend_from_slice(&json);
        out.extend_from_slice(&(bin.len() as u32).to_le_bytes());
        out.extend_from_slice(b"BIN\0");
        out.extend_from_slice(&bin);
        out
    }

    fn gltf_json_glb() -> String {
        r#"{"asset":{"version":"2.0"},"scene":0,"scenes":[{"nodes":[0]}],"nodes":[{"mesh":0}],
"meshes":[{"primitives":[{"attributes":{"POSITION":0}}]}],
"accessors":[{"bufferView":0,"componentType":5126,"count":3,"type":"VEC3","min":[0,0,0],"max":[1,1,0]}],
"bufferViews":[{"buffer":0,"byteLength":36}],
"buffers":[{"byteLength":36}]}"#
            .to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::fixtures::*;
    use super::*;

    #[test]
    fn glb_is_accepted() {
        let c = inspect(&glb()).unwrap();
        assert_eq!(c.format, ModelFormat::Glb);
        assert_eq!(c.summary.triangles, 1);
        assert!(c.external_uris.is_empty());
    }

    #[test]
    fn gltf_lists_external_uris_but_not_data_uris() {
        let json = gltf_json("scene.bin", Some("tex/a.png"));
        let c = inspect(json.as_bytes()).unwrap();
        assert_eq!(c.format, ModelFormat::Gltf);
        assert_eq!(c.external_uris, vec!["scene.bin", "tex/a.png"]);
        let c = inspect(&gltf_embedded()).unwrap();
        assert!(c.external_uris.is_empty());
    }

    #[test]
    fn non_gltf_content_is_rejected() {
        for (bytes, what) in [
            (&b"<!DOCTYPE html><html></html>"[..], "html"),
            (&b"\x89PNG\r\n\x1a\n0000"[..], "png"),
            (&b"PK\x03\x04zipzipzip"[..], "zip"),
            (&b""[..], "empty"),
        ] {
            assert!(
                matches!(inspect(bytes), Err(ModelError::NotGltf(_))),
                "{what}"
            );
        }
    }

    #[test]
    fn json_that_is_not_gltf_is_rejected() {
        assert!(inspect(br#"{"hello":"world"}"#).is_err());
        assert!(inspect(b"{ not json").is_err());
    }

    #[test]
    fn truncated_glb_is_rejected() {
        let mut g = glb();
        g.truncate(g.len() - 20);
        assert!(inspect(&g).is_err());
    }

    #[test]
    fn draco_required_is_reported_clearly() {
        let json = gltf_json("a.bin", None).replace(
            r#""asset""#,
            r#""extensionsUsed":["KHR_draco_mesh_compression"],"extensionsRequired":["KHR_draco_mesh_compression"],"asset""#,
        );
        match inspect(json.as_bytes()) {
            Err(ModelError::UnsupportedExtensions(s)) => assert!(s.contains("draco")),
            other => panic!("unexpected {other:?}"),
        }
    }

    #[test]
    fn staged_files_load_with_the_gltf_crate() {
        let dir = std::env::temp_dir().join(format!("gltfcheck_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("a.glb"), glb()).unwrap();
        validate_files(&dir.join("a.glb")).unwrap();
        // .gltf whose external buffer is missing fails.
        std::fs::write(dir.join("b.gltf"), gltf_json("missing.bin", None)).unwrap();
        assert!(validate_files(&dir.join("b.gltf")).is_err());
        std::fs::write(dir.join("missing.bin"), triangle_bin()).unwrap();
        validate_files(&dir.join("b.gltf")).unwrap();
        let _ = std::fs::remove_dir_all(dir);
    }
}
