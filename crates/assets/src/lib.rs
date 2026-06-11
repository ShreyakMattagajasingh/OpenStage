//! Asset metadata, catalog, search, cache.

pub mod cache;
pub mod database;
pub mod metadata;
pub mod scanner;
pub mod search;
pub mod validation;

pub use database::Catalog;
pub use metadata::{
    validate_visual_for_category, AssetCategory, AssetMeta, AssetVisualMeta, AttachmentRule,
    ColorSlotMeta,
};
pub use scanner::scan_metadata_dir;
pub use search::{
    rank_for_prompt, search_assets, search_by_tags, search_compatible, AssetQuery,
    AssetSearchResult, SearchRankingBreakdown,
};
