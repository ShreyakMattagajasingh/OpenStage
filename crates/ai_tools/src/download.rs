//! Download, validate and import models into the user library.
//!
//! Safety rules enforced here:
//! * only `http`/`https` URLs (see [`crate::net`]), size and time limits;
//! * the bytes must parse as GLB or glTF (the `gltf` crate); HTML, images,
//!   archives and everything else are refused;
//! * a `.gltf` may pull external files only from the same origin as the
//!   `.gltf` itself, only through relative URIs made of safe path segments
//!   (no `..`, no absolute paths, no drive letters, no backslashes), with a
//!   count and size limit;
//! * files are first written to a staging folder, fully loaded with
//!   `gltf::import`, then moved to `<library>/models/<id>/`; only after that
//!   the sidecar is written;
//! * nothing downloaded is ever executed.

use std::path::{Path, PathBuf};

use assets::{
    is_valid_library_id, write_library_record, AssetCategory, AssetMeta, AssetSource, LibraryRecord,
};
use percent_encoding::percent_decode_str;
use ring::digest::{Context, SHA256};
use url::Url;

use crate::config::ToolConfig;
use crate::gltf_check::{self, ModelError, ModelFormat, ModelSummary};
use crate::net::{parse_http_url, FetchError, HttpClient};
use crate::safe_name::{is_safe_segment, sanitize_file_name, slug};

/// Metadata the caller (a tool or a library resolver) supplies.
#[derive(Debug, Clone, Default)]
pub struct ImportHints {
    pub name: Option<String>,
    pub category: Option<AssetCategory>,
    pub author: Option<String>,
    pub license: Option<String>,
    pub license_url: Option<String>,
    pub attribution: Option<String>,
    pub page_url: Option<String>,
    /// `"url"`, `"khronos"`, `"polypizza"`, `"file"`. Empty means `"url"`.
    pub source_kind: String,
    pub source_id: Option<String>,
    pub tags: Vec<String>,
}

#[derive(Debug, thiserror::Error)]
pub enum ImportError {
    #[error(transparent)]
    Fetch(#[from] FetchError),
    #[error(transparent)]
    Model(#[from] ModelError),
    #[error("external file {uri:?} rejected: {reason}")]
    External { uri: String, reason: String },
    #[error("model references {0} external files; the limit is {1}")]
    TooManyFiles(usize, usize),
    #[error("model is larger than the {0} byte total limit")]
    TooBig(u64),
    #[error("{0}")]
    Local(String),
    #[error("filesystem error: {0}")]
    Io(String),
}

#[derive(Debug, Clone)]
pub struct ImportedModel {
    pub id: String,
    pub display_name: String,
    pub format: ModelFormat,
    /// Absolute path of the main file in the library.
    pub main_file: PathBuf,
    pub summary: ModelSummary,
    pub record: LibraryRecord,
    /// The same content was already in the library; nothing was written.
    pub already_present: bool,
}

enum ExternalSource<'a> {
    Http { client: &'a HttpClient, base: Url },
    Dir(PathBuf),
}

pub struct Importer<'a> {
    pub cfg: &'a ToolConfig,
    pub http: &'a HttpClient,
}

impl<'a> Importer<'a> {
    pub fn new(cfg: &'a ToolConfig, http: &'a HttpClient) -> Self {
        Self { cfg, http }
    }

    /// Download `url` and import it.
    pub fn download_and_import(
        &self,
        url: &str,
        hints: ImportHints,
    ) -> Result<ImportedModel, ImportError> {
        let url = parse_http_url(url)?;
        let main = self.http.get(&url, &[], self.cfg.max_file_bytes)?;
        let name_hint = main
            .disposition_name
            .clone()
            .or_else(|| {
                main.url
                    .path_segments()
                    .and_then(|mut s| s.next_back())
                    .map(|s| percent_decode_str(s).decode_utf8_lossy().to_string())
            })
            .unwrap_or_default();
        let mut hints = hints;
        if hints.source_kind.is_empty() {
            hints.source_kind = "url".into();
        }
        let ext = ExternalSource::Http {
            client: self.http,
            base: main.url.clone(),
        };
        self.import_bytes(
            main.bytes,
            &name_hint,
            ext,
            hints,
            Some(main.url.to_string()),
        )
    }

    /// Import a local `.glb` / `.gltf` (external files only from its folder).
    pub fn import_local_file(
        &self,
        path: &Path,
        hints: ImportHints,
    ) -> Result<ImportedModel, ImportError> {
        let meta = std::fs::metadata(path)
            .map_err(|e| ImportError::Local(format!("cannot read {}: {e}", path.display())))?;
        if !meta.is_file() {
            return Err(ImportError::Local(format!(
                "{} is not a file",
                path.display()
            )));
        }
        if meta.len() > self.cfg.max_file_bytes {
            return Err(ImportError::Fetch(FetchError::TooLarge {
                limit: self.cfg.max_file_bytes,
            }));
        }
        let bytes = std::fs::read(path)
            .map_err(|e| ImportError::Local(format!("cannot read {}: {e}", path.display())))?;
        let name_hint = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("")
            .to_string();
        let dir = path.parent().map(Path::to_path_buf).unwrap_or_default();
        let mut hints = hints;
        if hints.source_kind.is_empty() {
            hints.source_kind = "file".into();
        }
        self.import_bytes(bytes, &name_hint, ExternalSource::Dir(dir), hints, None)
    }

    fn import_bytes(
        &self,
        main_bytes: Vec<u8>,
        name_hint: &str,
        ext: ExternalSource<'_>,
        hints: ImportHints,
        source_url: Option<String>,
    ) -> Result<ImportedModel, ImportError> {
        let check = gltf_check::inspect(&main_bytes)?;

        // External files (for .gltf, or the rare GLB that references some).
        if check.external_uris.len() > self.cfg.max_external_files {
            return Err(ImportError::TooManyFiles(
                check.external_uris.len(),
                self.cfg.max_external_files,
            ));
        }
        let mut total = main_bytes.len() as u64;
        let mut externals: Vec<(PathBuf, Vec<u8>)> = Vec::new();
        for uri in &check.external_uris {
            let rel = plan_external(uri)?;
            let bytes = self.fetch_external(&ext, uri, &rel)?;
            total += bytes.len() as u64;
            if total > self.cfg.max_total_bytes {
                return Err(ImportError::TooBig(self.cfg.max_total_bytes));
            }
            externals.push((rel, bytes));
        }
        externals.sort_by(|a, b| a.0.cmp(&b.0));

        // Names and ids.
        let clean = sanitize_file_name(name_hint);
        let stem = Path::new(&clean)
            .file_stem()
            .and_then(|s| s.to_str())
            .filter(|s| !s.is_empty())
            .unwrap_or("model");
        let stem = sanitize_file_name(stem);
        let stem = stem.trim_end_matches(['.', '_']);
        let stem = if stem.is_empty() { "model" } else { stem };
        let file_name = format!("{stem}.{}", check.format.extension());
        if !is_safe_segment(&file_name) {
            return Err(ImportError::Local(
                "could not derive a safe file name".into(),
            ));
        }

        let mut ctx = Context::new(&SHA256);
        ctx.update(&main_bytes);
        for (rel, bytes) in &externals {
            ctx.update(rel.to_string_lossy().as_bytes());
            ctx.update(bytes);
        }
        let digest = hex(ctx.finish().as_ref());
        let id = format!("lib_{}_{}", slug(stem, 40), &digest[..8]);
        debug_assert!(is_valid_library_id(&id));

        let lib = self.cfg.library_root();
        let target = lib.join("models").join(&id);
        let rel_model = format!("models/{id}/{file_name}");
        let display_name = hints
            .name
            .clone()
            .filter(|n| !n.trim().is_empty())
            .unwrap_or_else(|| prettify(stem));

        let record = LibraryRecord {
            meta: AssetMeta {
                id: id.clone(),
                display_name: display_name.clone(),
                category: hints.category.unwrap_or(AssetCategory::Body),
                model: rel_model.clone(),
                tags: {
                    let mut t = vec!["library".to_string(), "imported".to_string()];
                    t.push(hints.source_kind.clone());
                    t.extend(hints.tags.iter().cloned());
                    t.dedup();
                    t
                },
                ..AssetMeta::default()
            },
            source: Some(AssetSource {
                kind: hints.source_kind.clone(),
                source_id: hints.source_id.clone(),
                url: source_url,
                page_url: hints.page_url.clone(),
                author: hints.author.clone(),
                license: hints.license.clone(),
                license_url: hints.license_url.clone(),
                attribution: hints.attribution.clone(),
                sha256: Some(digest),
                bytes: total,
                downloaded_at_unix: now_unix(),
                original_file_name: if name_hint.is_empty() {
                    None
                } else {
                    Some(name_hint.to_string())
                },
            }),
        };

        let main_file = target.join(&file_name);
        let existing_sidecar = lib.join("metadata").join(format!("{id}.json"));
        if main_file.is_file() && existing_sidecar.is_file() {
            return Ok(ImportedModel {
                id,
                display_name,
                format: check.format,
                main_file,
                summary: check.summary,
                record,
                already_present: true,
            });
        }

        // Stage, validate by fully loading, then move into place.
        let staging = lib.join(".staging").join(random_hex());
        let result = (|| -> Result<(), ImportError> {
            std::fs::create_dir_all(&staging).map_err(io_err)?;
            std::fs::write(staging.join(&file_name), &main_bytes).map_err(io_err)?;
            for (rel, bytes) in &externals {
                let dest = staging.join(rel);
                if let Some(parent) = dest.parent() {
                    std::fs::create_dir_all(parent).map_err(io_err)?;
                }
                std::fs::write(&dest, bytes).map_err(io_err)?;
            }
            gltf_check::validate_files(&staging.join(&file_name))?;
            if target.exists() {
                std::fs::remove_dir_all(&target).map_err(io_err)?;
            }
            std::fs::create_dir_all(target.parent().unwrap_or(&lib)).map_err(io_err)?;
            std::fs::rename(&staging, &target).map_err(io_err)?;
            write_library_record(&lib, &record).map_err(|e| {
                let _ = std::fs::remove_dir_all(&target);
                ImportError::Io(e.to_string())
            })?;
            Ok(())
        })();
        if result.is_err() {
            let _ = std::fs::remove_dir_all(&staging);
        }
        result?;
        let _ = std::fs::remove_dir(lib.join(".staging"));

        Ok(ImportedModel {
            id,
            display_name,
            format: check.format,
            main_file,
            summary: check.summary,
            record,
            already_present: false,
        })
    }

    fn fetch_external(
        &self,
        src: &ExternalSource<'_>,
        uri: &str,
        rel: &Path,
    ) -> Result<Vec<u8>, ImportError> {
        match src {
            ExternalSource::Http { client, base } => {
                let url = base.join(uri).map_err(|e| ImportError::External {
                    uri: uri.into(),
                    reason: e.to_string(),
                })?;
                if !crate::net::same_origin(base, &url) {
                    return Err(ImportError::External {
                        uri: uri.into(),
                        reason: "points to a different origin".into(),
                    });
                }
                let got = client.get_same_origin(&url, &[], self.cfg.max_file_bytes)?;
                Ok(got.bytes)
            }
            ExternalSource::Dir(dir) => {
                let path = dir.join(rel);
                let canon_dir = dir
                    .canonicalize()
                    .map_err(|e| ImportError::Local(e.to_string()))?;
                let canon = path.canonicalize().map_err(|e| ImportError::External {
                    uri: uri.into(),
                    reason: format!("cannot read: {e}"),
                })?;
                if !canon.starts_with(&canon_dir) {
                    return Err(ImportError::External {
                        uri: uri.into(),
                        reason: "resolves outside the model folder".into(),
                    });
                }
                let len = std::fs::metadata(&canon).map_err(io_err)?.len();
                if len > self.cfg.max_file_bytes {
                    return Err(ImportError::Fetch(FetchError::TooLarge {
                        limit: self.cfg.max_file_bytes,
                    }));
                }
                std::fs::read(&canon).map_err(io_err)
            }
        }
    }
}

/// Validate a URI taken from a `.gltf` and turn it into the relative path the
/// file will have inside the library. Rejects anything that is not a plain
/// relative path of safe segments.
pub fn plan_external(uri: &str) -> Result<PathBuf, ImportError> {
    let reject = |reason: &str| {
        Err(ImportError::External {
            uri: uri.to_string(),
            reason: reason.to_string(),
        })
    };
    if uri.is_empty() {
        return reject("empty URI");
    }
    if uri.starts_with('/') || uri.starts_with('\\') || uri.contains('\\') {
        return reject("absolute paths and backslashes are not allowed");
    }
    if uri.contains('?') || uri.contains('#') {
        return reject("query strings and fragments are not allowed");
    }
    let first = uri.split('/').next().unwrap_or("");
    if first.contains(':') {
        return reject(
            "URIs with a scheme or drive letter are not allowed (same-origin relative paths only)",
        );
    }
    let mut rel = PathBuf::new();
    for seg in uri.split('/') {
        let decoded = percent_decode_str(seg)
            .decode_utf8()
            .map_err(|_| ImportError::External {
                uri: uri.to_string(),
                reason: "invalid percent-encoding".into(),
            })?
            .to_string();
        if !is_safe_segment(&decoded) {
            return reject("path contains an unsafe segment (.., separators, reserved names ...)");
        }
        rel.push(decoded);
    }
    Ok(rel)
}

fn io_err(e: std::io::Error) -> ImportError {
    ImportError::Io(e.to_string())
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn random_hex() -> String {
    use ring::rand::SecureRandom;
    let mut b = [0u8; 8];
    let _ = ring::rand::SystemRandom::new().fill(&mut b);
    hex(&b)
}

fn now_unix() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn prettify(stem: &str) -> String {
    let s: String = stem
        .chars()
        .map(|c| if c == '_' || c == '-' { ' ' } else { c })
        .collect();
    let s = s.trim();
    if s.is_empty() || s == "model" {
        return "Imported model".into();
    }
    let mut cs = s.chars();
    match cs.next() {
        Some(f) => f.to_uppercase().collect::<String>() + cs.as_str(),
        None => "Imported model".into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gltf_check::fixtures::*;
    use crate::net::testserver::{Resp, TestServer};
    use crate::net::HttpLimits;

    fn setup(name: &str) -> (ToolConfig, HttpClient, PathBuf) {
        let dir = std::env::temp_dir().join(format!(
            "ai_tools_dl_{name}_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let mut cfg = ToolConfig::new(&dir);
        cfg.http = HttpLimits {
            allow_private_network: true,
            ..HttpLimits::default()
        };
        let http = HttpClient::new(cfg.http.clone());
        (cfg, http, dir)
    }

    fn hints() -> ImportHints {
        ImportHints {
            author: Some("Ada".into()),
            license: Some("CC0 1.0".into()),
            ..ImportHints::default()
        }
    }

    #[test]
    fn downloads_a_glb_through_redirects_and_records_provenance() {
        let (cfg, http, dir) = setup("glb");
        let srv = TestServer::start();
        srv.route("/dl", Resp::redirect("/files/Rubber%20Duck.glb"));
        srv.route("/files/Rubber%20Duck.glb", Resp::ok(glb()));
        let imp = Importer::new(&cfg, &http);
        let m = imp.download_and_import(&srv.url("/dl"), hints()).unwrap();
        assert!(m.id.starts_with("lib_rubber_duck_"));
        assert!(m.main_file.is_file());
        assert_eq!(m.format, ModelFormat::Glb);
        assert_eq!(m.summary.triangles, 1);
        assert!(!m.already_present);

        // Sidecar is readable by the assets crate with provenance.
        let recs = assets::scan_library_records(&cfg.library_root());
        assert_eq!(recs.len(), 1);
        let src = recs[0].source.as_ref().unwrap();
        assert_eq!(src.author.as_deref(), Some("Ada"));
        assert_eq!(src.license.as_deref(), Some("CC0 1.0"));
        assert!(src
            .url
            .as_deref()
            .unwrap()
            .ends_with("/files/Rubber%20Duck.glb"));
        assert_eq!(src.sha256.as_ref().unwrap().len(), 64);
        assert!(recs[0]
            .meta
            .model
            .starts_with("library:models/lib_rubber_duck_"));

        // Importing the same bytes again is a no-op.
        let again = imp.download_and_import(&srv.url("/dl"), hints()).unwrap();
        assert!(again.already_present);
        assert_eq!(again.id, m.id);
        assert_eq!(assets::scan_library_records(&cfg.library_root()).len(), 1);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn rejects_html_and_garbage_and_leaves_nothing_behind() {
        let (cfg, http, dir) = setup("bad");
        let srv = TestServer::start();
        srv.route(
            "/page",
            Resp::ok("<!DOCTYPE html><html>login</html>").header("Content-Type", "text/html"),
        );
        srv.route("/png", Resp::ok(png_1x1()));
        srv.route("/json", Resp::ok(r#"{"a":1}"#));
        let mut trunc = glb();
        trunc.truncate(60);
        srv.route("/trunc", Resp::ok(trunc));
        let imp = Importer::new(&cfg, &http);
        for p in ["/page", "/png", "/json", "/trunc", "/missing"] {
            assert!(
                imp.download_and_import(&srv.url(p), hints()).is_err(),
                "{p}"
            );
        }
        assert!(assets::scan_library_records(&cfg.library_root()).is_empty());
        let models = cfg.library_root().join("models");
        assert!(!models.exists() || std::fs::read_dir(models).unwrap().next().is_none());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn enforces_the_size_limit() {
        let (mut cfg, _http, dir) = setup("size");
        cfg.max_file_bytes = 100;
        let http = HttpClient::new(cfg.http.clone());
        let srv = TestServer::start();
        srv.route("/big.glb", Resp::ok(glb()));
        let err = Importer::new(&cfg, &http)
            .download_and_import(&srv.url("/big.glb"), hints())
            .unwrap_err();
        assert!(
            matches!(err, ImportError::Fetch(FetchError::TooLarge { .. })),
            "{err}"
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn blocks_non_http_urls_and_private_hosts_by_default() {
        let (mut cfg, _h, dir) = setup("block");
        cfg.http.allow_private_network = false;
        let http = HttpClient::new(cfg.http.clone());
        let imp = Importer::new(&cfg, &http);
        assert!(matches!(
            imp.download_and_import("file:///C:/Windows/win.ini", hints()),
            Err(ImportError::Fetch(FetchError::Scheme(_)))
        ));
        assert!(matches!(
            imp.download_and_import("http://127.0.0.1:9/x.glb", hints()),
            Err(ImportError::Fetch(FetchError::BlockedAddress(_)))
        ));
        assert!(matches!(
            imp.download_and_import("http://localhost:9/x.glb", hints()),
            Err(ImportError::Fetch(FetchError::BlockedAddress(_)))
        ));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn gltf_with_same_origin_externals_is_imported_with_structure() {
        let (cfg, http, dir) = setup("gltf");
        let srv = TestServer::start();
        srv.route(
            "/m/scene.gltf",
            Resp::ok(gltf_json("buffers/scene%20data.bin", Some("tex/a.png"))),
        );
        srv.route("/m/buffers/scene%20data.bin", Resp::ok(triangle_bin()));
        srv.route("/m/tex/a.png", Resp::ok(png_1x1()));
        let m = Importer::new(&cfg, &http)
            .download_and_import(&srv.url("/m/scene.gltf"), hints())
            .unwrap();
        assert_eq!(m.format, ModelFormat::Gltf);
        let base = m.main_file.parent().unwrap();
        assert!(base.join("buffers").join("scene data.bin").is_file());
        assert!(base.join("tex").join("a.png").is_file());
        assert!(m.record.source.as_ref().unwrap().bytes > 36);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn gltf_external_traversal_and_foreign_origin_are_rejected() {
        let (cfg, http, dir) = setup("evil");
        let srv = TestServer::start();
        let other = TestServer::start();
        other.route("/x.bin", Resp::ok(triangle_bin()));
        for (path, uri) in [
            ("/t1.gltf", "../secret.bin".to_string()),
            ("/t2.gltf", "%2e%2e/secret.bin".to_string()),
            ("/t3.gltf", "a/../../secret.bin".to_string()),
            ("/t4.gltf", other.url("/x.bin")),
            ("/t5.gltf", "//127.0.0.1/x.bin".to_string()),
            ("/t6.gltf", "/etc/passwd".to_string()),
            ("/t7.gltf", "C:/Windows/win.ini".to_string()),
            ("/t8.gltf", "file:///etc/passwd".to_string()),
            ("/t9.gltf", "a%2fb.bin".to_string()),
            ("/t10.gltf", "..%5csecret.bin".to_string()),
            ("/t11.gltf", "nul.bin".to_string()),
        ] {
            srv.route(path, Resp::ok(gltf_json(&uri, None)));
        }
        srv.route("/secret.bin", Resp::ok(triangle_bin()));
        let imp = Importer::new(&cfg, &http);
        for n in 1..=11 {
            let r = imp.download_and_import(&srv.url(&format!("/t{n}.gltf")), hints());
            assert!(r.is_err(), "t{n} must be rejected");
        }
        assert_eq!(
            other.hit_count("/x.bin"),
            0,
            "foreign origin must not be contacted"
        );
        assert_eq!(srv.hit_count("/secret.bin"), 0);
        assert!(assets::scan_library_records(&cfg.library_root()).is_empty());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn gltf_external_redirecting_to_another_origin_is_rejected() {
        let (cfg, http, dir) = setup("redir");
        let srv = TestServer::start();
        let other = TestServer::start();
        other.route("/x.bin", Resp::ok(triangle_bin()));
        srv.route("/s.gltf", Resp::ok(gltf_json("a.bin", None)));
        srv.route("/a.bin", Resp::redirect(&other.url("/x.bin")));
        let r = Importer::new(&cfg, &http).download_and_import(&srv.url("/s.gltf"), hints());
        assert!(
            matches!(r, Err(ImportError::Fetch(FetchError::CrossOrigin(_)))),
            "{r:?}"
        );
        assert_eq!(other.hit_count("/x.bin"), 0);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn too_many_external_files_and_total_budget() {
        let (mut cfg, _h, dir) = setup("limits");
        let srv = TestServer::start();
        srv.route("/s.gltf", Resp::ok(gltf_json("a.bin", Some("t.png"))));
        srv.route("/a.bin", Resp::ok(triangle_bin()));
        srv.route("/t.png", Resp::ok(png_1x1()));
        cfg.max_external_files = 1;
        let http = HttpClient::new(cfg.http.clone());
        assert!(matches!(
            Importer::new(&cfg, &http).download_and_import(&srv.url("/s.gltf"), hints()),
            Err(ImportError::TooManyFiles(2, 1))
        ));
        cfg.max_external_files = 8;
        cfg.max_total_bytes = 500;
        let r = Importer::new(&cfg, &http).download_and_import(&srv.url("/s.gltf"), hints());
        assert!(matches!(r, Err(ImportError::TooBig(500))), "{r:?}");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn hostile_file_names_never_escape_the_library() {
        let (cfg, http, dir) = setup("names");
        let srv = TestServer::start();
        srv.route(
            "/dl",
            Resp::ok(glb()).header(
                "Content-Disposition",
                "attachment; filename=\"..\\..\\..\\evil.glb\"",
            ),
        );
        let m = Importer::new(&cfg, &http)
            .download_and_import(&srv.url("/dl"), hints())
            .unwrap();
        assert!(m.main_file.starts_with(cfg.library_root().join("models")));
        assert!(m.id.starts_with("lib_evil_"));
        assert!(!dir.join("evil.glb").exists());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn local_import_reads_siblings_only_and_validates() {
        let (cfg, http, dir) = setup("local");
        let src = dir.join("src");
        std::fs::create_dir_all(&src).unwrap();
        std::fs::write(src.join("duck.glb"), glb()).unwrap();
        let imp = Importer::new(&cfg, &http);
        let m = imp
            .import_local_file(&src.join("duck.glb"), hints())
            .unwrap();
        assert_eq!(m.record.source.as_ref().unwrap().kind, "file");

        // .gltf referencing a file outside its folder is rejected.
        std::fs::write(dir.join("outside.bin"), triangle_bin()).unwrap();
        std::fs::write(src.join("bad.gltf"), gltf_json("../outside.bin", None)).unwrap();
        assert!(imp
            .import_local_file(&src.join("bad.gltf"), hints())
            .is_err());
        // Not a model.
        std::fs::write(src.join("x.glb"), b"hello").unwrap();
        assert!(imp.import_local_file(&src.join("x.glb"), hints()).is_err());
        assert!(imp
            .import_local_file(&src.join("nope.glb"), hints())
            .is_err());
        assert!(imp.import_local_file(&src, hints()).is_err());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn plan_external_accepts_plain_relative_paths() {
        assert_eq!(plan_external("a.bin").unwrap(), PathBuf::from("a.bin"));
        assert_eq!(
            plan_external("tex/My%20Tex.png").unwrap(),
            PathBuf::from("tex").join("My Tex.png")
        );
        for bad in [
            "",
            "..",
            "a/..",
            "./a",
            "a//b",
            "a:b",
            "http://x/y",
            "a\\b",
            "x?y",
            "x#y",
            "%FF",
        ] {
            assert!(plan_external(bad).is_err(), "{bad}");
        }
    }
}
