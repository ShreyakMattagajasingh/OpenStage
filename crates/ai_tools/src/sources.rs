//! Online model libraries with an open API.
//!
//! * **Khronos glTF Sample Assets** (`khronos`): no key. The index is
//!   `Models/model-index.json` in the public GitHub repository; every model has
//!   a README with a `## Legal` section naming copyright holder and license.
//! * **Poly Pizza** (`polypizza`): needs a free API key (`POLY_PIZZA_API_KEY`).
//!   Without a key the source is skipped and the search result says so.
//!
//! Both base URLs are configuration ([`ToolConfig`]) so tests can point them at
//! a local mock server.

use serde::Serialize;
use serde_json::Value;
use url::Url;

use crate::config::ToolConfig;
use crate::download::ImportHints;
use crate::net::HttpClient;

#[derive(Debug, Clone, PartialEq, Serialize, Default)]
pub struct SearchHit {
    /// `"khronos"` or `"polypizza"`; pass back to `download_model`.
    pub source: String,
    /// Id inside the source; pass back to `download_model`.
    pub id: String,
    pub title: String,
    pub author: Option<String>,
    pub license: Option<String>,
    pub license_url: Option<String>,
    pub page_url: Option<String>,
    pub thumbnail_url: Option<String>,
    pub download_url: Option<String>,
    pub tags: Vec<String>,
    pub animated: Option<bool>,
    pub triangles: Option<u64>,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct SearchOutcome {
    pub hits: Vec<SearchHit>,
    /// Human-readable remarks (skipped sources, missing keys, errors).
    pub notes: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SourceSel {
    All,
    Khronos,
    PolyPizza,
}

impl SourceSel {
    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "" | "all" => Some(Self::All),
            "khronos" | "gltf-sample-assets" => Some(Self::Khronos),
            "polypizza" | "poly.pizza" | "poly_pizza" => Some(Self::PolyPizza),
            _ => None,
        }
    }
}

/// A model resolved to a download URL plus provenance.
#[derive(Debug, Clone)]
pub struct Resolved {
    pub url: String,
    pub hints: ImportHints,
}

const INDEX_LIMIT: u64 = 2 * 1024 * 1024;
const README_LIMIT: u64 = 256 * 1024;
const API_LIMIT: u64 = 4 * 1024 * 1024;
const KHRONOS_REPO: &str = "https://github.com/KhronosGroup/glTF-Sample-Assets/tree/main/Models";

/// Search one or all sources. Per-source failures become notes, not errors.
pub fn search(
    cfg: &ToolConfig,
    http: &HttpClient,
    query: &str,
    source: SourceSel,
    limit: usize,
) -> SearchOutcome {
    let limit = limit.clamp(1, 50);
    let mut out = SearchOutcome::default();
    if matches!(source, SourceSel::All | SourceSel::Khronos) {
        match khronos_search(cfg, http, query, limit) {
            Ok(h) => out.hits.extend(h),
            Err(e) => out.notes.push(format!("khronos: {e}")),
        }
    }
    if matches!(source, SourceSel::All | SourceSel::PolyPizza) {
        if cfg.polypizza_key.is_none() {
            out.notes.push(format!(
                "polypizza: skipped, it needs a free API key (set {} in the MCP server's environment; get one at https://poly.pizza/docs/api)",
                crate::config::POLY_PIZZA_KEY_ENV
            ));
        } else {
            match polypizza_search(cfg, http, query, limit) {
                Ok(h) => out.hits.extend(h),
                Err(e) => out.notes.push(format!("polypizza: {e}")),
            }
        }
    }
    out
}

/// Resolve `(source, id)` from a search hit to a download URL and provenance.
pub fn resolve(
    cfg: &ToolConfig,
    http: &HttpClient,
    source: &str,
    id: &str,
) -> Result<Resolved, String> {
    match SourceSel::parse(source) {
        Some(SourceSel::Khronos) => khronos_resolve(cfg, http, id),
        Some(SourceSel::PolyPizza) => polypizza_resolve(cfg, http, id),
        _ => Err(format!(
            "unknown source {source:?}; use \"khronos\" or \"polypizza\""
        )),
    }
}

// ---------------------------------------------------------------- Khronos --

fn khronos_index(cfg: &ToolConfig, http: &HttpClient) -> Result<Vec<Value>, String> {
    let url = Url::parse(&format!(
        "{}/model-index.json",
        cfg.khronos_base.trim_end_matches('/')
    ))
    .map_err(|e| e.to_string())?;
    let got = http
        .get(&url, &[], INDEX_LIMIT)
        .map_err(|e| e.to_string())?;
    let v: Value =
        serde_json::from_slice(&got.bytes).map_err(|e| format!("bad index JSON: {e}"))?;
    v.as_array()
        .cloned()
        .ok_or_else(|| "index is not a JSON array".to_string())
}

fn khronos_variant(entry: &Value) -> Option<(&'static str, String)> {
    let variants = entry.get("variants")?;
    for key in ["glTF-Binary", "glTF"] {
        if let Some(file) = variants.get(key).and_then(Value::as_str) {
            return Some((key, file.to_string()));
        }
    }
    None
}

fn khronos_hit(cfg: &ToolConfig, entry: &Value) -> Option<SearchHit> {
    let name = entry.get("name")?.as_str()?.to_string();
    let base = cfg.khronos_base.trim_end_matches('/');
    let (dir, file) = khronos_variant(entry)?;
    let thumb = entry
        .get("screenshot")
        .and_then(Value::as_str)
        .map(|s| format!("{base}/{name}/{s}"));
    Some(SearchHit {
        source: "khronos".into(),
        title: entry
            .get("label")
            .and_then(Value::as_str)
            .unwrap_or(&name)
            .to_string(),
        id: name.clone(),
        author: None,
        license: None,
        license_url: None,
        page_url: Some(format!("{KHRONOS_REPO}/{name}")),
        thumbnail_url: thumb,
        download_url: Some(format!("{base}/{name}/{dir}/{file}")),
        tags: entry
            .get("tags")
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(|t| t.as_str().map(String::from))
                    .collect()
            })
            .unwrap_or_default(),
        animated: None,
        triangles: None,
    })
}

fn khronos_search(
    cfg: &ToolConfig,
    http: &HttpClient,
    query: &str,
    limit: usize,
) -> Result<Vec<SearchHit>, String> {
    let index = khronos_index(cfg, http)?;
    let tokens: Vec<String> = query
        .to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|t| !t.is_empty())
        .map(String::from)
        .collect();
    let mut scored: Vec<(usize, SearchHit)> = Vec::new();
    for entry in &index {
        let Some(hit) = khronos_hit(cfg, entry) else {
            continue;
        };
        let hay = format!("{} {} {}", hit.id, hit.title, hit.tags.join(" ")).to_lowercase();
        let matched = tokens.iter().filter(|t| hay.contains(t.as_str())).count();
        if tokens.is_empty() || matched == tokens.len() {
            scored.push((matched, hit));
        }
    }
    if scored.is_empty() && !tokens.is_empty() {
        // Fall back to any-token matches.
        for entry in &index {
            let Some(hit) = khronos_hit(cfg, entry) else {
                continue;
            };
            let hay = format!("{} {} {}", hit.id, hit.title, hit.tags.join(" ")).to_lowercase();
            let matched = tokens.iter().filter(|t| hay.contains(t.as_str())).count();
            if matched > 0 {
                scored.push((matched, hit));
            }
        }
    }
    scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.title.cmp(&b.1.title)));
    Ok(scored.into_iter().take(limit).map(|(_, h)| h).collect())
}

fn khronos_resolve(cfg: &ToolConfig, http: &HttpClient, id: &str) -> Result<Resolved, String> {
    let index = khronos_index(cfg, http)?;
    let entry = index
        .iter()
        .find(|e| {
            e.get("name")
                .and_then(Value::as_str)
                .is_some_and(|n| n.eq_ignore_ascii_case(id))
        })
        .ok_or_else(|| format!("no Khronos sample model named {id:?}"))?;
    let hit = khronos_hit(cfg, entry)
        .ok_or_else(|| format!("model {id:?} has no downloadable glTF variant"))?;
    let base = cfg.khronos_base.trim_end_matches('/');
    let readme_url = format!("{base}/{}/README.md", hit.id);
    let legal = Url::parse(&readme_url)
        .ok()
        .and_then(|u| http.get(&u, &[], README_LIMIT).ok())
        .map(|g| parse_khronos_legal(&String::from_utf8_lossy(&g.bytes), &readme_url));
    let legal = legal.unwrap_or_default();
    Ok(Resolved {
        url: hit.download_url.clone().unwrap_or_default(),
        hints: ImportHints {
            name: Some(hit.title.clone()),
            author: legal.author,
            license: legal.license,
            license_url: legal.license_url,
            attribution: legal.attribution,
            page_url: hit.page_url.clone(),
            source_kind: "khronos".into(),
            source_id: Some(hit.id.clone()),
            tags: hit.tags.clone(),
            category: None,
        },
    })
}

#[derive(Debug, Default, PartialEq)]
pub(crate) struct Legal {
    pub author: Option<String>,
    pub license: Option<String>,
    pub license_url: Option<String>,
    pub attribution: Option<String>,
}

/// Parse the `## Legal` section of a Khronos model README:
///
/// ```text
/// &copy; 2006, Sony. [SCEA Shared Source License, Version 1.0](../../LICENSES/SCEA.txt)
///
///  - Sony for Everything
/// ```
pub(crate) fn parse_khronos_legal(readme: &str, readme_url: &str) -> Legal {
    let mut in_legal = false;
    let mut lines: Vec<&str> = Vec::new();
    for line in readme.lines() {
        let t = line.trim();
        if t.starts_with("## ") {
            in_legal = t.eq_ignore_ascii_case("## legal");
            continue;
        }
        if in_legal && !t.is_empty() && !t.starts_with("<!--") {
            lines.push(t);
        }
    }
    let mut legal = Legal::default();
    let mut credits: Vec<String> = Vec::new();
    let mut copyright = None;
    for line in &lines {
        if let Some(rest) = line.strip_prefix("- ") {
            let who = rest.split(" for ").next().unwrap_or(rest).trim();
            if !who.is_empty() {
                credits.push(who.to_string());
            }
        } else if copyright.is_none() {
            copyright = Some(*line);
        }
    }
    if let Some(c) = copyright {
        // First markdown link is the license.
        if let Some(open) = c.find('[') {
            if let (Some(mid), Some(close)) = (c[open..].find("]("), c[open..].find(')')) {
                let text = &c[open + 1..open + mid];
                let link = &c[open + mid + 2..open + close];
                legal.license = Some(text.trim().to_string());
                legal.license_url = Url::parse(readme_url)
                    .ok()
                    .and_then(|b| b.join(link).ok())
                    .map(|u| u.to_string());
            }
        }
        let plain = c
            .replace("&copy;", "(c)")
            .split('[')
            .next()
            .unwrap_or("")
            .trim()
            .trim_end_matches('.')
            .to_string();
        if !plain.is_empty() {
            let mut att = plain.clone();
            if !credits.is_empty() {
                att.push_str("; credits: ");
                att.push_str(&credits.join(", "));
            }
            if let Some(l) = &legal.license {
                att.push_str(&format!("; license: {l}"));
            }
            legal.attribution = Some(att);
        }
        if credits.is_empty() {
            // "(c) 2006, Sony" -> "Sony"
            let who = plain
                .trim_start_matches("(c)")
                .trim()
                .trim_start_matches(|ch: char| {
                    ch.is_ascii_digit() || ch == ',' || ch == '-' || ch == ' '
                });
            if !who.is_empty() {
                legal.author = Some(who.to_string());
            }
        }
    }
    if !credits.is_empty() {
        legal.author = Some(credits.join(", "));
    }
    legal
}

// -------------------------------------------------------------- Poly Pizza --

fn pp_headers(cfg: &ToolConfig) -> Vec<(&'static str, String)> {
    vec![
        (
            "x-auth-token",
            cfg.polypizza_key.clone().unwrap_or_default(),
        ),
        ("accept", "application/json".to_string()),
    ]
}

fn first_str(v: &Value, keys: &[&str]) -> Option<String> {
    keys.iter()
        .find_map(|k| v.get(*k).and_then(Value::as_str))
        .map(|s| s.to_string())
        .filter(|s| !s.is_empty())
}

fn pp_model(v: &Value) -> Option<SearchHit> {
    let id = first_str(v, &["ID", "id", "Id"])?;
    let creator = v.get("Creator").or_else(|| v.get("creator"));
    let author = creator
        .and_then(|c| {
            c.as_str()
                .map(String::from)
                .or_else(|| first_str(c, &["Username", "username", "name"]))
        })
        .or_else(|| first_str(v, &["Author", "author"]));
    let tags = v
        .get("Tags")
        .or_else(|| v.get("tags"))
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(|t| t.as_str().map(String::from))
                .collect()
        })
        .unwrap_or_default();
    let license = first_str(v, &["Licence", "License", "licence", "license"]);
    let license_url = license.as_deref().and_then(|l| {
        let l = l.to_ascii_lowercase();
        if l.contains("cc0") {
            Some("https://creativecommons.org/publicdomain/zero/1.0/".to_string())
        } else if l.contains("cc-by") || l.contains("cc by") {
            Some("https://creativecommons.org/licenses/by/3.0/".to_string())
        } else {
            None
        }
    });
    Some(SearchHit {
        source: "polypizza".into(),
        title: first_str(v, &["Title", "title", "name"]).unwrap_or_else(|| id.clone()),
        page_url: Some(format!("https://poly.pizza/m/{id}")),
        thumbnail_url: first_str(v, &["Thumbnail", "thumbnail"]),
        download_url: first_str(v, &["Download", "download", "DownloadURL"]),
        author,
        license,
        license_url,
        tags,
        animated: v
            .get("Animated")
            .or_else(|| v.get("animated"))
            .and_then(Value::as_bool),
        triangles: v
            .get("Tri Count")
            .or_else(|| v.get("TriCount"))
            .or_else(|| v.get("triCount"))
            .and_then(Value::as_u64),
        id,
    })
}

fn pp_get(cfg: &ToolConfig, http: &HttpClient, path: &str) -> Result<Value, String> {
    let url = Url::parse(&format!(
        "{}{}",
        cfg.polypizza_base.trim_end_matches('/'),
        path
    ))
    .map_err(|e| e.to_string())?;
    let headers = pp_headers(cfg);
    let hdr: Vec<(&str, &str)> = headers.iter().map(|(k, v)| (*k, v.as_str())).collect();
    let got = http.get(&url, &hdr, API_LIMIT).map_err(|e| match e {
        crate::net::FetchError::Status(401) | crate::net::FetchError::Status(403) => {
            "the API key was rejected (HTTP 401/403)".to_string()
        }
        other => other.to_string(),
    })?;
    serde_json::from_slice(&got.bytes).map_err(|e| format!("bad JSON: {e}"))
}

fn polypizza_search(
    cfg: &ToolConfig,
    http: &HttpClient,
    query: &str,
    limit: usize,
) -> Result<Vec<SearchHit>, String> {
    let kw =
        percent_encoding::utf8_percent_encode(query.trim(), percent_encoding::NON_ALPHANUMERIC)
            .to_string();
    let v = pp_get(cfg, http, &format!("/search/{kw}?Limit={limit}&Page=0"))?;
    let arr = v
        .get("results")
        .or_else(|| v.get("models"))
        .and_then(Value::as_array)
        .ok_or_else(|| "response has no results array".to_string())?;
    Ok(arr.iter().filter_map(pp_model).take(limit).collect())
}

fn polypizza_resolve(cfg: &ToolConfig, http: &HttpClient, id: &str) -> Result<Resolved, String> {
    if cfg.polypizza_key.is_none() {
        return Err(format!(
            "Poly Pizza needs a free API key; set {}",
            crate::config::POLY_PIZZA_KEY_ENV
        ));
    }
    if !id
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
        || id.is_empty()
    {
        return Err("invalid Poly Pizza id".into());
    }
    let v = pp_get(cfg, http, &format!("/model/{id}"))?;
    let hit = pp_model(&v).ok_or_else(|| "model response has no ID".to_string())?;
    let url = hit
        .download_url
        .clone()
        .ok_or_else(|| "model has no download URL".to_string())?;
    Ok(Resolved {
        url,
        hints: ImportHints {
            name: Some(hit.title.clone()),
            author: hit.author.clone(),
            license: hit.license.clone(),
            license_url: hit.license_url.clone(),
            attribution: v
                .get("Attribution")
                .and_then(Value::as_str)
                .map(String::from)
                .or_else(|| {
                    Some(format!(
                        "\"{}\" by {} ({}) via Poly Pizza",
                        hit.title,
                        hit.author.clone().unwrap_or_else(|| "unknown".into()),
                        hit.license
                            .clone()
                            .unwrap_or_else(|| "license unknown".into())
                    ))
                }),
            page_url: hit.page_url.clone(),
            source_kind: "polypizza".into(),
            source_id: Some(hit.id.clone()),
            tags: hit.tags.clone(),
            category: None,
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::net::testserver::{Resp, TestServer};
    use crate::net::HttpLimits;

    fn cfg_for(khronos: &str, pp: &str, key: Option<&str>) -> (ToolConfig, HttpClient) {
        let mut cfg = ToolConfig::new(std::env::temp_dir());
        cfg.khronos_base = khronos.to_string();
        cfg.polypizza_base = pp.to_string();
        cfg.polypizza_key = key.map(String::from);
        cfg.http = HttpLimits {
            allow_private_network: true,
            ..HttpLimits::default()
        };
        let http = HttpClient::new(cfg.http.clone());
        (cfg, http)
    }

    const INDEX: &str = r#"[
      {"label":"Duck","name":"Duck","screenshot":"screenshot/screenshot.png","tags":["core","testing"],
       "variants":{"glTF":"Duck.gltf","glTF-Binary":"Duck.glb"}},
      {"label":"Animated Cube","name":"AnimatedCube","screenshot":"screenshot/screenshot.gif","tags":["core","animation"],
       "variants":{"glTF":"AnimatedCube.gltf"}},
      {"label":"Broken","name":"Broken","tags":[],"variants":{"glTF-Draco":"x.gltf"}}
    ]"#;

    const README: &str = "# Duck\n\n## Summary\n\nThe duck.\n\n## Legal\n\n&copy; 2006, Sony. [SCEA Shared Source License, Version 1.0](../../LICENSES/SCEA.txt)\n\n - Sony for Everything\n\n<!-- auto -->\n";

    #[test]
    fn khronos_search_matches_name_label_tags_and_builds_urls() {
        let srv = TestServer::start();
        srv.route("/Models/model-index.json", Resp::ok(INDEX));
        let (cfg, http) = cfg_for(&srv.url("/Models"), &srv.url("/pp"), None);

        let out = search(&cfg, &http, "duck", SourceSel::Khronos, 10);
        assert_eq!(out.hits.len(), 1);
        let h = &out.hits[0];
        assert_eq!(h.id, "Duck");
        assert_eq!(
            h.download_url.as_deref(),
            Some(srv.url("/Models/Duck/glTF-Binary/Duck.glb").as_str())
        );
        assert!(h.page_url.as_deref().unwrap().ends_with("/Models/Duck"));

        // glTF-only model uses the glTF variant; unusable entries are skipped.
        let out = search(&cfg, &http, "", SourceSel::Khronos, 10);
        assert_eq!(out.hits.len(), 2);
        let cube = out.hits.iter().find(|h| h.id == "AnimatedCube").unwrap();
        assert!(cube
            .download_url
            .as_deref()
            .unwrap()
            .ends_with("/AnimatedCube/glTF/AnimatedCube.gltf"));

        // Multi-word AND, then OR fallback.
        assert_eq!(
            search(&cfg, &http, "animated cube", SourceSel::Khronos, 10)
                .hits
                .len(),
            1
        );
        assert_eq!(
            search(&cfg, &http, "duck zebra", SourceSel::Khronos, 10)
                .hits
                .len(),
            1
        );
        assert!(search(&cfg, &http, "zebra", SourceSel::Khronos, 10)
            .hits
            .is_empty());
        assert_eq!(search(&cfg, &http, "", SourceSel::Khronos, 1).hits.len(), 1);
    }

    #[test]
    fn khronos_resolve_reads_license_and_author_from_readme() {
        let srv = TestServer::start();
        srv.route("/Models/model-index.json", Resp::ok(INDEX));
        srv.route("/Models/Duck/README.md", Resp::ok(README));
        let (cfg, http) = cfg_for(&srv.url("/Models"), "", None);
        let r = resolve(&cfg, &http, "khronos", "duck").unwrap();
        assert!(r.url.ends_with("/Duck/glTF-Binary/Duck.glb"));
        assert_eq!(
            r.hints.license.as_deref(),
            Some("SCEA Shared Source License, Version 1.0")
        );
        assert!(r
            .hints
            .license_url
            .as_deref()
            .unwrap()
            .ends_with("/LICENSES/SCEA.txt"));
        assert_eq!(r.hints.author.as_deref(), Some("Sony"));
        assert!(r
            .hints
            .attribution
            .as_deref()
            .unwrap()
            .contains("2006, Sony"));
        assert_eq!(r.hints.source_kind, "khronos");
        assert!(resolve(&cfg, &http, "khronos", "NoSuchModel").is_err());
        assert!(resolve(&cfg, &http, "nowhere", "x").is_err());
    }

    #[test]
    fn khronos_resolve_survives_a_missing_readme() {
        let srv = TestServer::start();
        srv.route("/Models/model-index.json", Resp::ok(INDEX));
        let (cfg, http) = cfg_for(&srv.url("/Models"), "", None);
        let r = resolve(&cfg, &http, "khronos", "AnimatedCube").unwrap();
        assert!(r.hints.license.is_none());
    }

    #[test]
    fn legal_parser_handles_credit_lists() {
        let md = "## Legal\n\nCC0\n\n - A for modelling\n - B for texture\n";
        let l = parse_khronos_legal(md, "http://x/Models/M/README.md");
        assert_eq!(l.author.as_deref(), Some("A, B"));
        assert_eq!(parse_khronos_legal("# nothing", "http://x/").author, None);
    }

    const PP_SEARCH: &str = r#"{"total":2,"results":[
      {"ID":"abc123","Title":"Low Poly Duck","Attribution":"Low Poly Duck by Ada [CC-BY] via Poly Pizza",
       "Thumbnail":"https://static.poly.pizza/abc123.webp","Download":"https://static.poly.pizza/abc123.glb",
       "Tri Count":412,"Creator":{"Username":"Ada","DPURL":"x"},"Category":"Animals","Tags":["duck","bird"],
       "Licence":"CC-BY 3.0","Animated":false},
      {"ID":"zzz","Title":"Plain","Download":"https://static.poly.pizza/zzz.glb","Licence":"CC0 1.0","Creator":"Bob"}
    ]}"#;

    #[test]
    fn polypizza_search_sends_key_and_parses_results() {
        let srv = TestServer::start();
        srv.route(
            "/v1.1/search/low%20poly%20duck?Limit=5&Page=0",
            Resp::ok(PP_SEARCH),
        );
        let (cfg, http) = cfg_for("", &srv.url("/v1.1"), Some("k-123"));
        let out = search(&cfg, &http, "low poly duck", SourceSel::PolyPizza, 5);
        assert!(out.notes.is_empty(), "{:?}", out.notes);
        assert_eq!(out.hits.len(), 2);
        let h = &out.hits[0];
        assert_eq!(h.id, "abc123");
        assert_eq!(h.author.as_deref(), Some("Ada"));
        assert_eq!(h.license.as_deref(), Some("CC-BY 3.0"));
        assert_eq!(h.triangles, Some(412));
        assert_eq!(h.page_url.as_deref(), Some("https://poly.pizza/m/abc123"));
        assert_eq!(out.hits[1].author.as_deref(), Some("Bob"));
        assert!(out.hits[1].license_url.as_deref().unwrap().contains("zero"));
        let reqs = srv.requests.lock().unwrap();
        assert_eq!(
            reqs[0].1.get("x-auth-token").map(String::as_str),
            Some("k-123")
        );
    }

    #[test]
    fn polypizza_without_key_is_skipped_with_a_note() {
        let srv = TestServer::start();
        let (cfg, http) = cfg_for("", &srv.url("/v1.1"), None);
        let out = search(&cfg, &http, "duck", SourceSel::PolyPizza, 5);
        assert!(out.hits.is_empty());
        assert!(out.notes[0].contains("POLY_PIZZA_API_KEY"));
        assert!(resolve(&cfg, &http, "polypizza", "abc").is_err());
        assert_eq!(srv.requests.lock().unwrap().len(), 0);
    }

    #[test]
    fn polypizza_rejected_key_and_resolve() {
        let srv = TestServer::start();
        srv.route("/v1.1/model/abc123", Resp::ok(
            r#"{"ID":"abc123","Title":"Low Poly Duck","Download":"https://static.poly.pizza/abc123.glb","Licence":"CC-BY 3.0","Creator":{"Username":"Ada"},"Attribution":"Low Poly Duck by Ada"}"#));
        let (cfg, http) = cfg_for("", &srv.url("/v1.1"), Some("k"));
        let r = resolve(&cfg, &http, "polypizza", "abc123").unwrap();
        assert_eq!(r.url, "https://static.poly.pizza/abc123.glb");
        assert_eq!(r.hints.author.as_deref(), Some("Ada"));
        assert_eq!(r.hints.attribution.as_deref(), Some("Low Poly Duck by Ada"));
        assert!(resolve(&cfg, &http, "polypizza", "../x").is_err());
        let out = search(&cfg, &http, "duck", SourceSel::PolyPizza, 5);
        assert!(out.notes[0].starts_with("polypizza:"), "{:?}", out.notes);
    }

    #[test]
    fn all_sources_merge_and_failures_become_notes() {
        let srv = TestServer::start();
        srv.route("/Models/model-index.json", Resp::ok(INDEX));
        let (cfg, http) = cfg_for(&srv.url("/Models"), &srv.url("/v1.1"), Some("k"));
        let out = search(&cfg, &http, "duck", SourceSel::All, 5);
        assert_eq!(out.hits.len(), 1);
        assert_eq!(out.notes.len(), 1); // Poly Pizza route missing -> 404 note
    }
}
