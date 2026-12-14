//! User library: models the user (or an AI tool) imported at run time, kept
//! under `<user_data>/library/` next to the read-only `assets/processed/`.
//!
//! The on-disk layout mirrors `assets/processed/`:
//!
//! ```text
//! <user_data>/library/
//!   metadata/<id>.json      one sidecar per model (same schema as AssetMeta)
//!   models/<id>/<file>      the GLB, or a .gltf with its external files
//! ```
//!
//! A sidecar is an ordinary [`AssetMeta`] JSON object, so
//! [`crate::scan_metadata_dir`] reads it unchanged. It may carry one extra
//! top-level key, `source`, with provenance (author, license, URL, hash); that
//! key is ignored by `AssetMeta` and read through [`LibraryRecord`].
//!
//! `AssetMeta::model` inside the sidecar is relative to the library root. When
//! the library is scanned through this module the path is rewritten to
//! `library:<relative path>` so that a catalog holding entries from both roots
//! can tell them apart; [`resolve_model_path`] undoes that.

use std::path::{Component, Path, PathBuf};

use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use tracing::warn;

use crate::database::Catalog;
use crate::metadata::AssetMeta;
use crate::scanner::scan_metadata_dir;

/// Directory name of the library inside the user-data folder.
pub const LIBRARY_DIR_NAME: &str = "library";
/// Prefix marking a model path as relative to the user library.
pub const LIBRARY_PREFIX: &str = "library:";

/// `<user_data>/library`.
pub fn library_root(user_data: &Path) -> PathBuf {
    user_data.join(LIBRARY_DIR_NAME)
}

/// Where an imported model came from. All fields optional except `kind`.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct AssetSource {
    /// `"khronos"`, `"polypizza"`, `"url"` or `"file"`.
    pub kind: String,
    /// Id inside the online library, when there is one.
    pub source_id: Option<String>,
    /// Exact URL the bytes were downloaded from (after redirects).
    pub url: Option<String>,
    /// Human-facing page of the model.
    pub page_url: Option<String>,
    pub author: Option<String>,
    /// License name, e.g. `"CC0 1.0"`; `None` or `"unknown"` when not stated.
    pub license: Option<String>,
    pub license_url: Option<String>,
    /// Ready-made attribution line, when the library supplies one.
    pub attribution: Option<String>,
    /// Lowercase hex SHA-256 of the main file.
    pub sha256: Option<String>,
    /// Total bytes stored (main file plus external files).
    pub bytes: u64,
    pub downloaded_at_unix: u64,
    pub original_file_name: Option<String>,
}

/// A library sidecar: the catalog metadata plus optional provenance.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct LibraryRecord {
    #[serde(flatten)]
    pub meta: AssetMeta,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<AssetSource>,
}

/// The directories a catalog is built from.
#[derive(Debug, Clone)]
pub struct AssetRoots {
    /// `assets/processed`.
    pub processed: PathBuf,
    /// `<user_data>/library`, when the user library should be included.
    pub library: Option<PathBuf>,
}

impl AssetRoots {
    pub fn new(processed: impl Into<PathBuf>, user_data: &Path) -> Self {
        Self {
            processed: processed.into(),
            library: Some(library_root(user_data)),
        }
    }

    pub fn processed_only(processed: impl Into<PathBuf>) -> Self {
        Self {
            processed: processed.into(),
            library: None,
        }
    }
}

/// True when `meta.model` points into the user library.
pub fn is_library_model(meta: &AssetMeta) -> bool {
    meta.model.starts_with(LIBRARY_PREFIX)
}

/// Ids are used as file and directory names: ASCII letters, digits, `_` and
/// `-` only, 1..=100 characters.
pub fn is_valid_library_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 100
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

fn is_safe_relative(rel: &str) -> bool {
    let p = Path::new(rel);
    !rel.is_empty()
        && !rel.contains('\\')
        && p.components().all(|c| matches!(c, Component::Normal(_)))
}

/// Read every library sidecar (with provenance). Model paths are rewritten
/// with [`LIBRARY_PREFIX`]. Unreadable files are skipped with a warning.
pub fn scan_library_records(library_root: &Path) -> Vec<LibraryRecord> {
    let dir = library_root.join("metadata");
    let Ok(entries) = std::fs::read_dir(&dir) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|s| s.to_str()) != Some("json") {
            continue;
        }
        let parsed = std::fs::read_to_string(&path)
            .map_err(anyhow::Error::from)
            .and_then(|t| serde_json::from_str::<LibraryRecord>(&t).map_err(anyhow::Error::from));
        match parsed {
            Ok(mut rec) => {
                if !is_valid_library_id(&rec.meta.id) || !is_safe_relative(&rec.meta.model) {
                    warn!(file = %path.display(), "library sidecar has an unsafe id or model path; skipping");
                    continue;
                }
                if !rec.meta.model.starts_with(LIBRARY_PREFIX) {
                    rec.meta.model = format!("{LIBRARY_PREFIX}{}", rec.meta.model);
                }
                out.push(rec);
            }
            Err(e) => {
                warn!(file = %path.display(), error = %e, "library sidecar unreadable; skipping")
            }
        }
    }
    out.sort_by(|a, b| a.meta.id.cmp(&b.meta.id));
    out
}

/// Library entries as plain [`AssetMeta`] (model paths prefixed).
pub fn scan_library_dir(library_root: &Path) -> Vec<AssetMeta> {
    scan_library_records(library_root)
        .into_iter()
        .map(|r| r.meta)
        .collect()
}

/// `assets/processed` followed by the user library. A library entry whose id
/// already exists in `processed` is dropped (built-in assets win).
pub fn scan_roots(roots: &AssetRoots) -> Vec<AssetMeta> {
    let mut all = scan_metadata_dir(&roots.processed);
    if let Some(lib) = &roots.library {
        for meta in scan_library_dir(lib) {
            if all.iter().any(|m| m.id == meta.id) {
                warn!(id = %meta.id, "library id collides with a built-in asset; skipping");
            } else {
                all.push(meta);
            }
        }
    }
    all
}

/// Absolute path of the model file for `meta`, or `None` when the stored path
/// is unsafe or points into a library that is not configured.
pub fn resolve_model_path(roots: &AssetRoots, meta: &AssetMeta) -> Option<PathBuf> {
    if let Some(rel) = meta.model.strip_prefix(LIBRARY_PREFIX) {
        if !is_safe_relative(rel) {
            return None;
        }
        return roots.library.as_ref().map(|l| l.join(rel));
    }
    let rel = meta.model.replace('\\', "/");
    if !is_safe_relative(&rel) {
        return None;
    }
    Some(roots.processed.join(rel))
}

/// Write `<library_root>/metadata/<id>.json` atomically. The id and model path
/// must be safe; the model path stays relative to the library root.
pub fn write_library_record(library_root: &Path, record: &LibraryRecord) -> Result<PathBuf> {
    if !is_valid_library_id(&record.meta.id) {
        bail!("invalid library id {:?}", record.meta.id);
    }
    let rel = record
        .meta
        .model
        .strip_prefix(LIBRARY_PREFIX)
        .unwrap_or(&record.meta.model);
    if !is_safe_relative(rel) {
        bail!("unsafe model path {:?}", record.meta.model);
    }
    let mut rec = record.clone();
    rec.meta.model = rel.to_string();
    let dir = library_root.join("metadata");
    std::fs::create_dir_all(&dir).with_context(|| format!("create {}", dir.display()))?;
    let final_path = dir.join(format!("{}.json", rec.meta.id));
    let tmp = dir.join(format!("{}.json.tmp", rec.meta.id));
    std::fs::write(&tmp, serde_json::to_vec_pretty(&rec)?)
        .with_context(|| format!("write {}", tmp.display()))?;
    std::fs::rename(&tmp, &final_path)
        .with_context(|| format!("rename to {}", final_path.display()))?;
    Ok(final_path)
}

impl Catalog {
    /// Upsert everything found under both roots; returns the number written.
    pub fn ingest_roots(&mut self, roots: &AssetRoots) -> Result<usize> {
        let metas = scan_roots(roots);
        self.upsert_many(&metas)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::metadata::AssetCategory;

    fn tmp(name: &str) -> PathBuf {
        let p = std::env::temp_dir().join(format!(
            "assets_library_{name}_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&p).unwrap();
        p
    }

    fn record(id: &str) -> LibraryRecord {
        LibraryRecord {
            meta: AssetMeta {
                id: id.into(),
                display_name: "Test Duck".into(),
                category: AssetCategory::Body,
                model: format!("models/{id}/duck.glb"),
                tags: vec!["library".into()],
                ..AssetMeta::default()
            },
            source: Some(AssetSource {
                kind: "url".into(),
                author: Some("Someone".into()),
                license: Some("CC0 1.0".into()),
                ..AssetSource::default()
            }),
        }
    }

    #[test]
    fn sidecar_round_trips_and_existing_scanner_reads_it() {
        let user = tmp("rt");
        let lib = library_root(&user);
        write_library_record(&lib, &record("lib_duck_1")).unwrap();

        let recs = scan_library_records(&lib);
        assert_eq!(recs.len(), 1);
        assert_eq!(recs[0].meta.model, "library:models/lib_duck_1/duck.glb");
        assert_eq!(
            recs[0].source.as_ref().unwrap().license.as_deref(),
            Some("CC0 1.0")
        );

        // The pre-existing scanner understands the same file (extra key ignored).
        let plain = scan_metadata_dir(&lib);
        assert_eq!(plain.len(), 1);
        assert_eq!(plain[0].model, "models/lib_duck_1/duck.glb");
        let _ = std::fs::remove_dir_all(user);
    }

    #[test]
    fn scan_roots_merges_and_builtin_wins_on_collision() {
        let user = tmp("merge");
        let processed = user.join("processed");
        std::fs::create_dir_all(processed.join("metadata")).unwrap();
        std::fs::write(
            processed.join("metadata/a.json"),
            r#"{"id":"body_a","displayName":"A","category":"body","model":"avatars/a.glb"}"#,
        )
        .unwrap();
        let lib = library_root(&user);
        write_library_record(&lib, &record("lib_x")).unwrap();
        write_library_record(&lib, &record("body_a")).unwrap(); // collides

        let roots = AssetRoots::new(&processed, &user);
        let all = scan_roots(&roots);
        assert_eq!(all.len(), 2);
        assert!(all
            .iter()
            .any(|m| m.id == "body_a" && m.model == "avatars/a.glb"));
        let x = all.iter().find(|m| m.id == "lib_x").unwrap();
        assert!(is_library_model(x));
        assert_eq!(
            resolve_model_path(&roots, x).unwrap(),
            lib.join("models/lib_x/duck.glb")
        );
        let a = all.iter().find(|m| m.id == "body_a").unwrap();
        assert_eq!(
            resolve_model_path(&roots, a).unwrap(),
            processed.join("avatars/a.glb")
        );
        let _ = std::fs::remove_dir_all(user);
    }

    #[test]
    fn catalog_ingests_both_roots() {
        let user = tmp("cat");
        let processed = user.join("processed");
        std::fs::create_dir_all(processed.join("metadata")).unwrap();
        write_library_record(&library_root(&user), &record("lib_y")).unwrap();
        let mut cat = Catalog::open(&user.join("c.sqlite")).unwrap();
        let n = cat
            .ingest_roots(&AssetRoots::new(&processed, &user))
            .unwrap();
        assert_eq!(n, 1);
        let found = cat.find("lib_y").unwrap().unwrap();
        assert!(found.model.starts_with(LIBRARY_PREFIX));
        drop(cat);
        let _ = std::fs::remove_dir_all(user);
    }

    #[test]
    fn unsafe_paths_and_ids_are_rejected() {
        let user = tmp("bad");
        let lib = library_root(&user);
        let mut r = record("lib_ok");
        r.meta.model = "../../etc/passwd".into();
        assert!(write_library_record(&lib, &r).is_err());
        let mut r = record("../evil");
        r.meta.model = "models/x.glb".into();
        assert!(write_library_record(&lib, &r).is_err());

        // A hand-edited sidecar with a traversal path is skipped on scan.
        std::fs::create_dir_all(lib.join("metadata")).unwrap();
        std::fs::write(
            lib.join("metadata/evil.json"),
            r#"{"id":"evil","displayName":"E","category":"body","model":"../../x.glb"}"#,
        )
        .unwrap();
        assert!(scan_library_records(&lib).is_empty());

        let roots = AssetRoots::new(user.join("p"), &user);
        let meta = AssetMeta {
            model: "library:../x.glb".into(),
            ..AssetMeta::default()
        };
        assert!(resolve_model_path(&roots, &meta).is_none());
        let _ = std::fs::remove_dir_all(user);
    }

    #[test]
    fn processed_only_roots_cannot_resolve_library_models() {
        let roots = AssetRoots::processed_only("p");
        let meta = AssetMeta {
            model: "library:models/x/y.glb".into(),
            ..AssetMeta::default()
        };
        assert!(resolve_model_path(&roots, &meta).is_none());
    }
}
