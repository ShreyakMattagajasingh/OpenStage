//! SQLite-backed asset catalog. Schema is created on first connection; v2
//! columns are added via `ALTER TABLE … ADD COLUMN` migration on open so that
//! existing v1 databases upgrade transparently.

use std::path::Path;

use anyhow::{Context, Result};
use rusqlite::{params, Connection, OptionalExtension};
use tracing::debug;

use crate::metadata::{AssetCategory, AssetMeta, AssetVisualMeta, AttachmentRule, ColorSlotMeta};

pub struct Catalog {
    conn: Connection,
}

impl Catalog {
    /// Open (or create) the catalog at `path`. Ensures the v1 schema exists and
    /// applies the v2 column migration if necessary.
    pub fn open(path: &Path) -> Result<Self> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .with_context(|| format!("create_dir_all {}", parent.display()))?;
        }
        let conn =
            Connection::open(path).with_context(|| format!("open sqlite at {}", path.display()))?;
        conn.execute_batch(SCHEMA_V1)
            .context("apply catalog v1 schema")?;
        migrate_v2(&conn);
        debug!(path = %path.display(), "asset catalog opened");
        Ok(Self { conn })
    }

    /// Upsert every asset; returns the count actually written.
    pub fn upsert_many(&mut self, assets: &[AssetMeta]) -> Result<usize> {
        let tx = self.conn.transaction()?;
        let mut count = 0;
        {
            let mut stmt = tx.prepare(UPSERT_SQL)?;
            for a in assets {
                let (r, g, b) = match a.default_color {
                    Some([r, g, b]) => (Some(r as f64), Some(g as f64), Some(b as f64)),
                    None => (None, None, None),
                };
                let tags_json = serde_json::to_string(&a.tags).unwrap_or_else(|_| "[]".into());
                let compat_body_json =
                    serde_json::to_string(&a.compatible_body_types).unwrap_or_else(|_| "[]".into());
                let semantic_tags_json =
                    serde_json::to_string(&a.semantic_tags).unwrap_or_else(|_| "[]".into());
                let prompt_synonyms_json =
                    serde_json::to_string(&a.prompt_synonyms).unwrap_or_else(|_| "[]".into());
                let style_tags_json =
                    serde_json::to_string(&a.style_tags).unwrap_or_else(|_| "[]".into());
                let compatible_slots_json =
                    serde_json::to_string(&a.compatible_slots).unwrap_or_else(|_| "[]".into());
                let conflicts_with_json =
                    serde_json::to_string(&a.conflicts_with).unwrap_or_else(|_| "[]".into());
                let color_slots_json =
                    serde_json::to_string(&a.color_slots).unwrap_or_else(|_| "[]".into());
                let attachment_rules_json =
                    serde_json::to_string(&a.attachment_rules).unwrap_or_else(|_| "[]".into());
                let generation_hints_json =
                    serde_json::to_string(&a.generation_hints).unwrap_or_else(|_| "[]".into());
                let visual_json = a
                    .visual
                    .as_ref()
                    .and_then(|v| serde_json::to_string(v).ok());

                stmt.execute(params![
                    a.id,
                    a.display_name,
                    a.category.as_sql_str(),
                    a.model,
                    a.thumbnail,
                    a.supports_color as i64,
                    r,
                    g,
                    b,
                    a.compatible_skeleton,
                    a.version as i64,
                    tags_json,
                    compat_body_json,
                    // v2 columns
                    a.version as i64, // schema_version mirrors version
                    semantic_tags_json,
                    prompt_synonyms_json,
                    style_tags_json,
                    compatible_slots_json,
                    conflicts_with_json,
                    color_slots_json,
                    visual_json,
                    attachment_rules_json,
                    generation_hints_json,
                ])?;
                count += 1;
            }
        }
        tx.commit()?;
        Ok(count)
    }

    pub fn all(&self) -> Result<Vec<AssetMeta>> {
        let mut stmt = self.conn.prepare(SELECT_ALL_SQL)?;
        let rows = stmt.query_map([], row_to_meta)?;
        rows.map(|r| r.map_err(anyhow::Error::from)).collect()
    }

    pub fn by_category(&self, cat: AssetCategory) -> Result<Vec<AssetMeta>> {
        let mut stmt = self.conn.prepare(SELECT_BY_CATEGORY_SQL)?;
        let rows = stmt.query_map(params![cat.as_sql_str()], row_to_meta)?;
        rows.map(|r| r.map_err(anyhow::Error::from)).collect()
    }

    pub fn find(&self, id: &str) -> Result<Option<AssetMeta>> {
        let mut stmt = self.conn.prepare(SELECT_BY_ID_SQL)?;
        Ok(stmt.query_row(params![id], row_to_meta).optional()?)
    }
}

/// Apply the v2 column migration. Each `ALTER TABLE ADD COLUMN` is tried and
/// silently ignored if the column already exists (SQLite returns a "duplicate
/// column" error in that case).
fn migrate_v2(conn: &Connection) {
    let migrations = [
        "ALTER TABLE assets ADD COLUMN schema_version INTEGER NOT NULL DEFAULT 1",
        "ALTER TABLE assets ADD COLUMN semantic_tags_json TEXT NOT NULL DEFAULT '[]'",
        "ALTER TABLE assets ADD COLUMN prompt_synonyms_json TEXT NOT NULL DEFAULT '[]'",
        "ALTER TABLE assets ADD COLUMN style_tags_json TEXT NOT NULL DEFAULT '[]'",
        "ALTER TABLE assets ADD COLUMN compatible_slots_json TEXT NOT NULL DEFAULT '[]'",
        "ALTER TABLE assets ADD COLUMN conflicts_with_json TEXT NOT NULL DEFAULT '[]'",
        "ALTER TABLE assets ADD COLUMN color_slots_json TEXT NOT NULL DEFAULT '[]'",
        "ALTER TABLE assets ADD COLUMN visual_json TEXT",
        "ALTER TABLE assets ADD COLUMN attachment_rules_json TEXT NOT NULL DEFAULT '[]'",
        "ALTER TABLE assets ADD COLUMN generation_hints_json TEXT NOT NULL DEFAULT '[]'",
    ];
    for sql in &migrations {
        let _ = conn.execute_batch(sql); // ignore "duplicate column" errors
    }
}

fn get_json_vec<T: serde::de::DeserializeOwned>(row: &rusqlite::Row<'_>, col: &str) -> Vec<T> {
    row.get::<_, Option<String>>(col)
        .ok()
        .flatten()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

fn row_to_meta(row: &rusqlite::Row<'_>) -> rusqlite::Result<AssetMeta> {
    let cat_str: String = row.get("category")?;
    let category = AssetCategory::from_sql_str(&cat_str).ok_or_else(|| {
        rusqlite::Error::FromSqlConversionFailure(
            0,
            rusqlite::types::Type::Text,
            format!("unknown asset category: {cat_str}").into(),
        )
    })?;

    let default_color: Option<[f32; 3]> = match (
        row.get::<_, Option<f64>>("default_color_r")?,
        row.get::<_, Option<f64>>("default_color_g")?,
        row.get::<_, Option<f64>>("default_color_b")?,
    ) {
        (Some(r), Some(g), Some(b)) => Some([r as f32, g as f32, b as f32]),
        _ => None,
    };

    let tags_json: String = row.get("tags_json")?;
    let tags: Vec<String> = serde_json::from_str(&tags_json).unwrap_or_default();
    let compat_body_json: String = row.get("compat_body_json")?;
    let compatible_body_types: Vec<String> =
        serde_json::from_str(&compat_body_json).unwrap_or_default();

    // v2 columns (may not exist in very old DBs — use fallback via get_json_vec)
    let visual: Option<AssetVisualMeta> = row
        .get::<_, Option<String>>("visual_json")
        .ok()
        .flatten()
        .and_then(|s| serde_json::from_str(&s).ok());

    Ok(AssetMeta {
        id: row.get("id")?,
        display_name: row.get("display_name")?,
        category,
        model: row.get("model")?,
        thumbnail: row.get("thumbnail")?,
        supports_color: row.get::<_, i64>("supports_color")? != 0,
        default_color,
        compatible_body_types,
        compatible_skeleton: row.get("compatible_skeleton")?,
        tags,
        version: row.get::<_, i64>("version")? as u32,
        // v2
        semantic_tags: get_json_vec(row, "semantic_tags_json"),
        prompt_synonyms: get_json_vec(row, "prompt_synonyms_json"),
        style_tags: get_json_vec(row, "style_tags_json"),
        compatible_slots: get_json_vec(row, "compatible_slots_json"),
        conflicts_with: get_json_vec(row, "conflicts_with_json"),
        color_slots: get_json_vec::<ColorSlotMeta>(row, "color_slots_json"),
        attachment_rules: get_json_vec::<AttachmentRule>(row, "attachment_rules_json"),
        generation_hints: get_json_vec(row, "generation_hints_json"),
        visual,
    })
}

const SCHEMA_V1: &str = r#"
CREATE TABLE IF NOT EXISTS assets (
    id              TEXT PRIMARY KEY NOT NULL,
    display_name    TEXT NOT NULL,
    category        TEXT NOT NULL,
    model           TEXT NOT NULL,
    thumbnail       TEXT,
    supports_color  INTEGER NOT NULL DEFAULT 0,
    default_color_r REAL,
    default_color_g REAL,
    default_color_b REAL,
    compatible_skeleton TEXT,
    version         INTEGER NOT NULL DEFAULT 1,
    tags_json       TEXT NOT NULL DEFAULT '[]',
    compat_body_json TEXT NOT NULL DEFAULT '[]'
);
CREATE INDEX IF NOT EXISTS idx_assets_category ON assets(category);
"#;

const UPSERT_SQL: &str = r#"
INSERT INTO assets (
    id, display_name, category, model, thumbnail,
    supports_color, default_color_r, default_color_g, default_color_b,
    compatible_skeleton, version, tags_json, compat_body_json,
    schema_version, semantic_tags_json, prompt_synonyms_json, style_tags_json,
    compatible_slots_json, conflicts_with_json, color_slots_json, visual_json,
    attachment_rules_json, generation_hints_json
) VALUES (
    ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13,
    ?14, ?15, ?16, ?17, ?18, ?19, ?20, ?21, ?22, ?23
)
ON CONFLICT(id) DO UPDATE SET
    display_name            = excluded.display_name,
    category                = excluded.category,
    model                   = excluded.model,
    thumbnail               = excluded.thumbnail,
    supports_color          = excluded.supports_color,
    default_color_r         = excluded.default_color_r,
    default_color_g         = excluded.default_color_g,
    default_color_b         = excluded.default_color_b,
    compatible_skeleton     = excluded.compatible_skeleton,
    version                 = excluded.version,
    tags_json               = excluded.tags_json,
    compat_body_json        = excluded.compat_body_json,
    schema_version          = excluded.schema_version,
    semantic_tags_json      = excluded.semantic_tags_json,
    prompt_synonyms_json    = excluded.prompt_synonyms_json,
    style_tags_json         = excluded.style_tags_json,
    compatible_slots_json   = excluded.compatible_slots_json,
    conflicts_with_json     = excluded.conflicts_with_json,
    color_slots_json        = excluded.color_slots_json,
    visual_json             = excluded.visual_json,
    attachment_rules_json   = excluded.attachment_rules_json,
    generation_hints_json   = excluded.generation_hints_json
"#;

const SELECT_ALL_SQL: &str = "SELECT * FROM assets ORDER BY display_name";
const SELECT_BY_CATEGORY_SQL: &str =
    "SELECT * FROM assets WHERE category = ?1 ORDER BY display_name";
const SELECT_BY_ID_SQL: &str = "SELECT * FROM assets WHERE id = ?1";
