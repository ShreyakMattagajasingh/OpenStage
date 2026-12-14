//! Asset metadata, catalog, search, cache.

pub mod cache;
pub mod database;
pub mod library;
pub mod metadata;
pub mod scanner;
pub mod search;
pub mod validation;

pub use database::Catalog;
pub use library::{
    is_library_model, is_valid_library_id, library_root, resolve_model_path, scan_library_dir,
    scan_library_records, scan_roots, write_library_record, AssetRoots, AssetSource, LibraryRecord,
    LIBRARY_DIR_NAME, LIBRARY_PREFIX,
};
pub use metadata::{
    validate_visual_for_category, AssetCategory, AssetMeta, AssetVisualMeta, AttachmentRule,
    ColorSlotMeta,
};
pub use scanner::scan_metadata_dir;
pub use search::{
    rank_for_prompt, search_assets, search_by_tags, search_compatible, AssetQuery,
    AssetSearchResult, SearchRankingBreakdown,
};
