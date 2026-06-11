//! Deterministic, local-only asset search and ranking.
//!
//! No network calls, no ML, no embeddings. All scoring is token-overlap + boolean
//! compatibility checks. Results are stable for the same query + catalog inputs.

use crate::metadata::{AssetCategory, AssetMeta};

/// Input parameters for an asset search.
#[derive(Debug, Clone, Default)]
pub struct AssetQuery {
    /// Free-text prompt tokenised into words for overlap scoring.
    pub prompt: Option<String>,
    /// Require all listed tags to match (AND logic against `tags` + `semantic_tags`).
    pub tags: Vec<String>,
    /// If `Some`, only return assets in this category.
    pub category: Option<AssetCategory>,
    /// If `Some` and `include_incompatible = false`, exclude assets whose
    /// `compatible_body_types` list does not contain this value (unless the list
    /// is empty, which means "universal").
    pub compatible_body_type: Option<String>,
    /// If `Some` and `include_incompatible = false`, exclude assets whose
    /// `compatible_skeleton` does not match.
    pub compatible_skeleton: Option<String>,
    /// When `false` (default), incompatible assets are filtered out entirely.
    /// When `true`, incompatible assets are included but scored lower.
    pub include_incompatible: bool,
}

/// Per-result breakdown of how the score was calculated.
#[derive(Debug, Clone, PartialEq)]
pub struct SearchRankingBreakdown {
    pub exact_id_match: bool,
    pub tag_overlap: usize,
    pub synonym_overlap: usize,
    pub display_name_overlap: usize,
    pub category_match: bool,
    pub compatibility_match: bool,
    pub conflict_penalty: i32,
    pub style_bonus: i32,
    pub total_score: i32,
}

impl SearchRankingBreakdown {
    /// One-line human-readable reason for the top scoring signal.
    pub fn top_reason(&self) -> String {
        if self.exact_id_match {
            return "exact id match".into();
        }
        if self.synonym_overlap > 0 {
            return format!("matches {} synonym(s)", self.synonym_overlap);
        }
        if self.tag_overlap > 0 {
            return format!("matches {} tag(s)", self.tag_overlap);
        }
        if self.display_name_overlap > 0 {
            return format!("name contains {} query word(s)", self.display_name_overlap);
        }
        if self.style_bonus > 0 {
            return format!("style match (+{})", self.style_bonus);
        }
        "no strong match".into()
    }
}

/// One ranked hit returned by `search_assets`.
#[derive(Debug, Clone)]
pub struct AssetSearchResult {
    pub asset: AssetMeta,
    pub score: i32,
    pub breakdown: SearchRankingBreakdown,
}

// ── Scoring constants ──────────────────────────────────────────────────────────

const SCORE_EXACT_ID: i32 = 1000;
const SCORE_TAG_TOKEN: i32 = 100;
const SCORE_SYNONYM_TOKEN: i32 = 100;
const SCORE_DISPLAY_NAME_TOKEN: i32 = 10;
const SCORE_CATEGORY_MATCH: i32 = 50;
const SCORE_COMPAT_MATCH: i32 = 20;
const SCORE_STYLE_TAG: i32 = 10;
const PENALTY_INCOMPATIBLE: i32 = -200;

// ── Public API ─────────────────────────────────────────────────────────────────

/// Filter and rank `assets` against `query`. Returns results sorted by score
/// descending, then by `display_name` ascending for stable ties.
pub fn search_assets(assets: &[AssetMeta], query: &AssetQuery) -> Vec<AssetSearchResult> {
    let tokens = query.prompt.as_deref().map(tokenise).unwrap_or_default();

    let mut results: Vec<AssetSearchResult> = assets
        .iter()
        .filter_map(|a| {
            // Category hard-filter.
            if let Some(cat) = query.category {
                if a.category != cat {
                    return None;
                }
            }

            // Tag hard-filter (all required tags must match).
            for required in &query.tags {
                let lc = required.to_lowercase();
                let in_tags = a.tags.iter().any(|t| t.to_lowercase() == lc);
                let in_semantic = a.semantic_tags.iter().any(|t| t.to_lowercase() == lc);
                if !in_tags && !in_semantic {
                    return None;
                }
            }

            let breakdown = compute_breakdown(a, &tokens, query);

            // Compatibility hard-filter (when include_incompatible = false).
            if !query.include_incompatible && breakdown.total_score < 0 {
                // Negative score from incompatibility penalty means incompatible.
                // Only filter if there's an explicit incompatibility signal.
                let compat_fail = is_incompatible(a, query);
                if compat_fail {
                    return None;
                }
            }

            Some(AssetSearchResult {
                score: breakdown.total_score,
                asset: a.clone(),
                breakdown,
            })
        })
        .collect();

    results.sort_by(|a, b| {
        b.score
            .cmp(&a.score)
            .then_with(|| a.asset.display_name.cmp(&b.asset.display_name))
    });
    results
}

/// Convenience wrapper: rank all assets by a free-text prompt only.
pub fn rank_for_prompt(assets: &[AssetMeta], prompt: &str) -> Vec<AssetSearchResult> {
    search_assets(
        assets,
        &AssetQuery {
            prompt: Some(prompt.to_string()),
            include_incompatible: true,
            ..Default::default()
        },
    )
}

/// Return all assets compatible with a given body type + skeleton, ranked by
/// display name (no text scoring).
pub fn search_compatible(
    assets: &[AssetMeta],
    body_type: Option<&str>,
    skeleton: Option<&str>,
) -> Vec<AssetSearchResult> {
    search_assets(
        assets,
        &AssetQuery {
            compatible_body_type: body_type.map(str::to_string),
            compatible_skeleton: skeleton.map(str::to_string),
            include_incompatible: false,
            ..Default::default()
        },
    )
}

/// Return all assets that have any of the given tags.
pub fn search_by_tags(assets: &[AssetMeta], tags: &[String]) -> Vec<AssetSearchResult> {
    search_assets(
        assets,
        &AssetQuery {
            tags: tags.to_vec(),
            include_incompatible: true,
            ..Default::default()
        },
    )
}

// ── Internal helpers ───────────────────────────────────────────────────────────

fn tokenise(text: &str) -> Vec<String> {
    text.split(|c: char| !c.is_alphanumeric())
        .filter(|t| !t.is_empty())
        .map(|t| t.to_lowercase())
        .collect()
}

fn is_incompatible(asset: &AssetMeta, query: &AssetQuery) -> bool {
    if let Some(bt) = &query.compatible_body_type {
        if !asset.compatible_body_types.is_empty()
            && !asset
                .compatible_body_types
                .iter()
                .any(|b| b.to_lowercase() == bt.to_lowercase())
        {
            return true;
        }
    }
    if let Some(sk) = &query.compatible_skeleton {
        if let Some(asset_sk) = &asset.compatible_skeleton {
            if asset_sk.to_lowercase() != sk.to_lowercase() {
                return true;
            }
        }
    }
    false
}

fn compute_breakdown(
    asset: &AssetMeta,
    tokens: &[String],
    query: &AssetQuery,
) -> SearchRankingBreakdown {
    let mut score: i32 = 0;

    // Exact id match.
    let exact_id_match = query
        .prompt
        .as_deref()
        .map(|p| p.trim() == asset.id)
        .unwrap_or(false);
    if exact_id_match {
        score += SCORE_EXACT_ID;
    }

    // Token overlap: tags + semantic_tags.
    let all_tags: Vec<String> = asset
        .tags
        .iter()
        .chain(asset.semantic_tags.iter())
        .map(|t| t.to_lowercase())
        .collect();
    let tag_overlap = tokens
        .iter()
        .filter(|tok| all_tags.iter().any(|t| t.contains(tok.as_str())))
        .count();
    score += tag_overlap as i32 * SCORE_TAG_TOKEN;

    // Synonym overlap.
    let synonyms: Vec<String> = asset
        .prompt_synonyms
        .iter()
        .flat_map(|s| tokenise(s))
        .collect();
    let synonym_overlap = tokens.iter().filter(|tok| synonyms.contains(tok)).count();
    score += synonym_overlap as i32 * SCORE_SYNONYM_TOKEN;

    // Display name word overlap.
    let name_tokens = tokenise(&asset.display_name);
    let display_name_overlap = tokens
        .iter()
        .filter(|tok| name_tokens.contains(tok))
        .count();
    score += display_name_overlap as i32 * SCORE_DISPLAY_NAME_TOKEN;

    // Category match bonus.
    let category_match = query.category == Some(asset.category);
    if category_match {
        score += SCORE_CATEGORY_MATCH;
    }

    // Compatibility.
    let incompatible = is_incompatible(asset, query);
    let compatibility_match = !incompatible;
    if incompatible {
        score += PENALTY_INCOMPATIBLE;
    } else if query.compatible_body_type.is_some() || query.compatible_skeleton.is_some() {
        score += SCORE_COMPAT_MATCH;
    }

    // Style tag bonus.
    let style_bonus = if !tokens.is_empty() {
        let style_hits = asset
            .style_tags
            .iter()
            .filter(|st| {
                tokens
                    .iter()
                    .any(|tok| st.to_lowercase().contains(tok.as_str()))
            })
            .count();
        style_hits as i32 * SCORE_STYLE_TAG
    } else {
        0
    };
    score += style_bonus;

    // Conflict penalty: penalise assets that conflict with something in the query's
    // compatible set (placeholder — detailed cross-asset logic lives in Stage 29+).
    let conflict_penalty = 0;

    SearchRankingBreakdown {
        exact_id_match,
        tag_overlap,
        synonym_overlap,
        display_name_overlap,
        category_match,
        compatibility_match,
        conflict_penalty,
        style_bonus,
        total_score: score,
    }
}

// ── Tests ──────────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;
    use crate::metadata::AssetCategory;

    fn make_asset(
        id: &str,
        display_name: &str,
        category: AssetCategory,
        tags: &[&str],
    ) -> AssetMeta {
        AssetMeta {
            id: id.to_string(),
            display_name: display_name.to_string(),
            category,
            model: format!("avatars/{id}.glb"),
            tags: tags.iter().map(|t| t.to_string()).collect(),
            ..AssetMeta::default()
        }
    }

    fn catalog() -> Vec<AssetMeta> {
        vec![
            make_asset("body_001", "Phase 4 Rig", AssetCategory::Body, &["rigged"]),
            make_asset(
                "top_casual_001",
                "Casual Tee",
                AssetCategory::Top,
                &["casual", "shirt"],
            ),
            make_asset(
                "hair_long_001",
                "Long Wavy Hair",
                AssetCategory::Hair,
                &["hair", "long"],
            ),
            make_asset(
                "hat_baseball_001",
                "Baseball Cap",
                AssetCategory::Hat,
                &["hat", "cap"],
            ),
        ]
    }

    #[test]
    fn ranking_is_deterministic() {
        let assets = catalog();
        let query = AssetQuery {
            prompt: Some("casual shirt".into()),
            include_incompatible: true,
            ..Default::default()
        };
        let r1 = search_assets(&assets, &query);
        let r2 = search_assets(&assets, &query);
        let ids1: Vec<_> = r1.iter().map(|r| r.asset.id.clone()).collect();
        let ids2: Vec<_> = r2.iter().map(|r| r.asset.id.clone()).collect();
        assert_eq!(ids1, ids2, "search results must be deterministic");
        // Casual Tee should score highest for "casual shirt".
        assert_eq!(ids1[0], "top_casual_001");
    }

    #[test]
    fn compatibility_filtering_excludes_wrong_body_type() {
        let mut asset = make_asset("top_body_a", "Top A", AssetCategory::Top, &[]);
        asset.compatible_body_types = vec!["body_type_a".into()];

        let mut asset_b = make_asset("top_body_b", "Top B", AssetCategory::Top, &[]);
        asset_b.compatible_body_types = vec!["body_type_b".into()];

        let assets = vec![asset, asset_b];
        let results = search_compatible(&assets, Some("body_type_a"), None);
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].asset.id, "top_body_a");
    }

    #[test]
    fn exact_id_match_scores_highest() {
        let assets = catalog();
        let results = rank_for_prompt(&assets, "body_001");
        assert!(!results.is_empty());
        assert_eq!(results[0].asset.id, "body_001");
        assert!(results[0].breakdown.exact_id_match);
        assert_eq!(results[0].score, SCORE_EXACT_ID);
    }

    #[test]
    fn empty_query_returns_all_ranked_by_display_name() {
        let assets = catalog();
        let query = AssetQuery {
            include_incompatible: true,
            ..Default::default()
        };
        let results = search_assets(&assets, &query);
        assert_eq!(results.len(), assets.len());
        // All scores are 0; stable sort by display_name.
        let names: Vec<_> = results
            .iter()
            .map(|r| r.asset.display_name.as_str())
            .collect();
        let mut sorted = names.clone();
        sorted.sort_unstable();
        assert_eq!(names, sorted, "ties should be broken by display_name asc");
    }
}
