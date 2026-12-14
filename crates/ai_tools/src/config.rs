//! Configuration of the pure tools.

use std::path::{Path, PathBuf};

use crate::net::HttpLimits;

/// Environment variable holding an optional Poly Pizza API key.
pub const POLY_PIZZA_KEY_ENV: &str = "POLY_PIZZA_API_KEY";

#[derive(Debug, Clone)]
pub struct ToolConfig {
    /// The user-data folder (the library lives in `<user_data>/library`).
    pub user_data: PathBuf,
    pub http: HttpLimits,
    /// Largest single file accepted (main file or one external file).
    pub max_file_bytes: u64,
    /// Largest total size of a model with its external files.
    pub max_total_bytes: u64,
    /// Most external files a `.gltf` may pull in.
    pub max_external_files: usize,
    /// Directory holding `model-index.json` and one folder per model.
    pub khronos_base: String,
    /// Poly Pizza API root (the part before `/search/...`).
    pub polypizza_base: String,
    /// Poly Pizza needs a (free) API key; when `None` the library is skipped.
    pub polypizza_key: Option<String>,
}

impl ToolConfig {
    pub fn new(user_data: impl Into<PathBuf>) -> Self {
        Self {
            user_data: user_data.into(),
            http: HttpLimits::default(),
            max_file_bytes: 50 * 1024 * 1024,
            max_total_bytes: 150 * 1024 * 1024,
            max_external_files: 64,
            khronos_base:
                "https://raw.githubusercontent.com/KhronosGroup/glTF-Sample-Assets/main/Models"
                    .into(),
            polypizza_base: "https://api.poly.pizza/v1.1".into(),
            polypizza_key: None,
        }
    }

    /// Like [`ToolConfig::new`], reading optional settings from the environment:
    /// `POLY_PIZZA_API_KEY`, and for mirrors/tests `OPENSTAGE_KHRONOS_BASE`,
    /// `OPENSTAGE_POLYPIZZA_BASE`, `OPENSTAGE_ALLOW_PRIVATE_NETWORK=1`.
    pub fn from_env(user_data: impl Into<PathBuf>) -> Self {
        let mut cfg = Self::new(user_data);
        if let Ok(b) = std::env::var("OPENSTAGE_KHRONOS_BASE") {
            if !b.trim().is_empty() {
                cfg.khronos_base = b.trim().to_string();
            }
        }
        if let Ok(b) = std::env::var("OPENSTAGE_POLYPIZZA_BASE") {
            if !b.trim().is_empty() {
                cfg.polypizza_base = b.trim().to_string();
            }
        }
        if matches!(
            std::env::var("OPENSTAGE_ALLOW_PRIVATE_NETWORK").as_deref(),
            Ok("1")
        ) {
            // For tests and local mirrors only; the AI cannot set this.
            cfg.http.allow_private_network = true;
        }
        cfg.polypizza_key = std::env::var(POLY_PIZZA_KEY_ENV)
            .ok()
            .map(|k| k.trim().to_string())
            .filter(|k| !k.is_empty());
        cfg
    }

    pub fn library_root(&self) -> PathBuf {
        assets::library_root(&self.user_data)
    }

    pub fn user_data(&self) -> &Path {
        &self.user_data
    }
}
