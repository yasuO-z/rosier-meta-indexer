//! Saved search and filter queries serialized as versioned JSON.
//!
//! Lives in the `parts` layer (no `gpui`, `db`, or `library` imports) and uses
//! `serde_json::Value` so no extra `serde` derive dependency is required.

use std::path::PathBuf;

use anyhow::{Context, Result, anyhow};
use serde_json::{Value, json};

use crate::query::{NodeCmp, NodeOp, NodeRule, SearchFilter};
use crate::tags::TagMode;

pub const CURRENT_VERSION: u32 = 1;

/// Collapses runs of whitespace and trims outer spaces; returns `None` if empty.
pub fn normalize_name(raw: &str) -> Option<String> {
    let collapsed: Vec<&str> = raw.split_whitespace().collect();
    if collapsed.is_empty() { None } else { Some(collapsed.join(" ")) }
}

/// Case-insensitive comparison matching SQLite `COLLATE NOCASE` semantics for
/// names stored in `saved_query`.
pub fn same_name(a: &str, b: &str) -> bool {
    a.to_lowercase() == b.to_lowercase()
}

/// Library scope captured in a saved query.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum SavedScope {
    #[default]
    All,
    Favorites,
    Unfinished,
    Rated,
    Continue,
    Hidden,
    Folder(PathBuf),
}

/// Complete serializable snapshot of a browse query state.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SavedQueryPayload {
    pub version: u32,
    pub search_text: String,
    pub filter: SearchFilter,
    pub tags: Vec<String>,
    pub tag_mode: TagMode,
    pub kind: String,
    pub sort: String,
    pub sort_dir: Option<String>,
    pub scope: SavedScope,
}

impl Default for SavedQueryPayload {
    fn default() -> Self {
        Self {
            version: CURRENT_VERSION,
            search_text: String::new(),
            filter: SearchFilter::default(),
            tags: Vec::new(),
            tag_mode: TagMode::default(),
            kind: "all".to_string(),
            sort: "name".to_string(),
            sort_dir: None,
            scope: SavedScope::All,
        }
    }
}

/// Persisted row from the `saved_query` table.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SavedQuery {
    pub id: i64,
    pub name: String,
    pub payload: SavedQueryPayload,
    pub created: i64,
    pub modified: i64,
}

fn node_op_to_str(op: NodeOp) -> &'static str {
    match op {
        NodeOp::And => "and",
        NodeOp::Or => "or",
        NodeOp::Not => "not",
    }
}

fn node_op_from_str(s: &str) -> NodeOp {
    match s.to_ascii_lowercase().as_str() {
        "or" => NodeOp::Or,
        "not" => NodeOp::Not,
        _ => NodeOp::And,
    }
}

fn node_cmp_to_str(cmp: NodeCmp) -> &'static str {
    match cmp {
        NodeCmp::Contains => "contains",
        NodeCmp::StartsWith => "starts_with",
        NodeCmp::EndsWith => "ends_with",
        NodeCmp::Equals => "equals",
    }
}

fn node_cmp_from_str(s: &str) -> NodeCmp {
    match s.to_ascii_lowercase().as_str() {
        "starts_with" => NodeCmp::StartsWith,
        "ends_with" => NodeCmp::EndsWith,
        "equals" => NodeCmp::Equals,
        _ => NodeCmp::Contains,
    }
}

fn get_str(obj: &serde_json::Map<String, Value>, key: &str) -> String {
    obj.get(key).and_then(Value::as_str).unwrap_or_default().to_string()
}

fn get_opt_bool(obj: &serde_json::Map<String, Value>, key: &str) -> Option<bool> {
    obj.get(key).and_then(Value::as_bool)
}

impl SavedQueryPayload {
    pub fn to_json(&self) -> String {
        let rules: Vec<Value> = self
            .filter
            .node_rules
            .iter()
            .map(|r| {
                json!({
                    "active": r.active,
                    "op": node_op_to_str(r.op),
                    "node": r.node,
                    "property": r.property,
                    "cmp": node_cmp_to_str(r.cmp),
                    "value": r.value,
                })
            })
            .collect();
        let scope = match &self.scope {
            SavedScope::All => json!({ "type": "all" }),
            SavedScope::Favorites => json!({ "type": "favorites" }),
            SavedScope::Unfinished => json!({ "type": "unfinished" }),
            SavedScope::Rated => json!({ "type": "rated" }),
            SavedScope::Continue => json!({ "type": "continue" }),
            SavedScope::Hidden => json!({ "type": "hidden" }),
            SavedScope::Folder(p) => json!({ "type": "folder", "path": p.to_string_lossy() }),
        };
        let filter = json!({
            "prompt": self.filter.prompt,
            "prompt_ex": self.filter.prompt_ex,
            "negative": self.filter.negative,
            "negative_ex": self.filter.negative_ex,
            "steps": self.filter.steps,
            "cfg": self.filter.cfg,
            "sampler": self.filter.sampler,
            "seed": self.filter.seed,
            "model": self.filter.model,
            "model_hash": self.filter.model_hash,
            "size": self.filter.size,
            "rating": self.filter.rating,
            "aesthetic": self.filter.aesthetic,
            "hypernet": self.filter.hypernet,
            "date": self.filter.date,
            "path": self.filter.path,
            "folder": self.filter.folder,
            "favorite": self.filter.favorite,
            "nsfw": self.filter.nsfw,
            "no_metadata": self.filter.no_metadata,
            "node_rules": rules,
        });
        let value = json!({
            "version": CURRENT_VERSION,
            "search_text": self.search_text,
            "filter": filter,
            "tags": self.tags,
            "tag_mode": self.tag_mode.key(),
            "kind": self.kind,
            "sort": self.sort,
            "sort_dir": self.sort_dir,
            "scope": scope,
        });
        serde_json::to_string(&value).unwrap_or_else(|_| "{}".to_string())
    }

    pub fn from_json(raw: &str) -> Result<Self> {
        let value: Value = serde_json::from_str(raw).context("parsing saved query JSON")?;
        let obj = value.as_object().ok_or_else(|| anyhow!("saved query JSON must be an object"))?;

        let version = obj.get("version").and_then(Value::as_u64).map_or(CURRENT_VERSION, |v| v as u32);
        let search_text = get_str(obj, "search_text");

        let mut filter = SearchFilter::default();
        if let Some(fobj) = obj.get("filter").and_then(Value::as_object) {
            filter.prompt = get_str(fobj, "prompt");
            filter.prompt_ex = get_str(fobj, "prompt_ex");
            filter.negative = get_str(fobj, "negative");
            filter.negative_ex = get_str(fobj, "negative_ex");
            filter.steps = get_str(fobj, "steps");
            filter.cfg = get_str(fobj, "cfg");
            filter.sampler = get_str(fobj, "sampler");
            filter.seed = get_str(fobj, "seed");
            filter.model = get_str(fobj, "model");
            filter.model_hash = get_str(fobj, "model_hash");
            filter.size = get_str(fobj, "size");
            filter.rating = get_str(fobj, "rating");
            filter.aesthetic = get_str(fobj, "aesthetic");
            filter.hypernet = get_str(fobj, "hypernet");
            filter.date = get_str(fobj, "date");
            filter.path = get_str(fobj, "path");
            filter.folder = get_str(fobj, "folder");
            filter.favorite = get_opt_bool(fobj, "favorite");
            filter.nsfw = get_opt_bool(fobj, "nsfw");
            filter.no_metadata = get_opt_bool(fobj, "no_metadata");
            if let Some(arr) = fobj.get("node_rules").and_then(Value::as_array) {
                for item in arr {
                    if let Some(robj) = item.as_object() {
                        filter.node_rules.push(NodeRule {
                            active: robj.get("active").and_then(Value::as_bool).unwrap_or(true),
                            op: robj.get("op").and_then(Value::as_str).map_or(NodeOp::And, node_op_from_str),
                            node: get_str(robj, "node"),
                            property: get_str(robj, "property"),
                            cmp: robj.get("cmp").and_then(Value::as_str).map_or(NodeCmp::Contains, node_cmp_from_str),
                            value: get_str(robj, "value"),
                        });
                    }
                }
            }
        }

        let tags = obj
            .get("tags")
            .and_then(Value::as_array)
            .map_or_default(|arr| arr.iter().filter_map(|v| v.as_str().map(str::to_string)).collect());

        let tag_mode = obj.get("tag_mode").and_then(Value::as_str).and_then(TagMode::from_key).unwrap_or_default();

        let kind = match obj.get("kind").and_then(Value::as_str) {
            Some("photos" | "videos" | "books") => obj["kind"].as_str().unwrap_or("all").to_string(),
            _ => "all".to_string(),
        };
        let sort = match obj.get("sort").and_then(Value::as_str) {
            Some("date" | "size" | "taken") => obj["sort"].as_str().unwrap_or("name").to_string(),
            _ => "name".to_string(),
        };
        let sort_dir = match obj.get("sort_dir").and_then(Value::as_str) {
            Some("desc") => Some("desc".to_string()),
            Some("asc") => Some("asc".to_string()),
            _ => None,
        };

        let scope = match obj.get("scope").and_then(Value::as_object) {
            Some(sobj) => match sobj.get("type").and_then(Value::as_str) {
                Some("favorites") => SavedScope::Favorites,
                Some("unfinished") => SavedScope::Unfinished,
                Some("rated") => SavedScope::Rated,
                Some("continue") => SavedScope::Continue,
                Some("hidden") => SavedScope::Hidden,
                Some("folder") => match sobj.get("path").and_then(Value::as_str).filter(|s| !s.is_empty()) {
                    Some(p) => SavedScope::Folder(PathBuf::from(p)),
                    None => SavedScope::All,
                },
                _ => SavedScope::All,
            },
            None => SavedScope::All,
        };

        Ok(Self { version, search_text, filter, tags, tag_mode, kind, sort, sort_dir, scope })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_and_compare_names() {
        assert_eq!(normalize_name("   "), None);
        assert_eq!(normalize_name("  My\t\nSaved   Query "), Some("My Saved Query".to_string()));
        assert!(same_name("Anime Best", "anime best"));
        assert!(!same_name("Anime", "Photo"));
    }

    #[test]
    fn payload_full_round_trip() {
        let payload = SavedQueryPayload {
            version: CURRENT_VERSION,
            search_text: "red fox -blurry".into(),
            filter: SearchFilter {
                prompt: "fox".into(),
                prompt_ex: "cat".into(),
                negative: "watermark".into(),
                negative_ex: "good".into(),
                steps: ">=20".into(),
                cfg: "6..8".into(),
                sampler: "euler|dpm*".into(),
                seed: "123*".into(),
                model: "sdxl".into(),
                model_hash: "abcd".into(),
                size: "landscape".into(),
                rating: ">=4".into(),
                aesthetic: ">6".into(),
                hypernet: "anime".into(),
                date: "2026-01-01..2026-12-31".into(),
                path: "trip".into(),
                folder: "day1".into(),
                favorite: Some(true),
                nsfw: Some(false),
                no_metadata: Some(false),
                node_rules: vec![
                    NodeRule {
                        active: true,
                        op: NodeOp::And,
                        node: "KSampler".into(),
                        property: "steps".into(),
                        cmp: NodeCmp::Equals,
                        value: "30".into(),
                    },
                    NodeRule {
                        active: false,
                        op: NodeOp::Not,
                        node: "LoraLoader".into(),
                        property: "lora_name".into(),
                        cmp: NodeCmp::Contains,
                        value: "bad".into(),
                    },
                    NodeRule {
                        active: true,
                        op: NodeOp::Or,
                        node: "CLIPTextEncode".into(),
                        property: "text".into(),
                        cmp: NodeCmp::StartsWith,
                        value: "masterpiece".into(),
                    },
                    NodeRule {
                        active: true,
                        op: NodeOp::And,
                        node: "SaveImage".into(),
                        property: "filename_prefix".into(),
                        cmp: NodeCmp::EndsWith,
                        value: "final".into(),
                    },
                ],
            },
            tags: vec!["fox".into(), "winter".into()],
            tag_mode: TagMode::Or,
            kind: "photos".into(),
            sort: "date".into(),
            sort_dir: Some("desc".into()),
            scope: SavedScope::Folder(PathBuf::from("/pics/trip")),
        };

        let encoded = payload.to_json();
        let decoded = SavedQueryPayload::from_json(&encoded).unwrap();
        assert_eq!(decoded, payload);
    }

    #[test]
    fn partial_and_forward_compatible_json_uses_defaults() {
        let minimal = SavedQueryPayload::from_json("{}").unwrap();
        assert_eq!(minimal, SavedQueryPayload::default());

        let partial = SavedQueryPayload::from_json(
            r#"{"version":99,"search_text":"fox","unknown_field":123,"filter":{"steps":"30","extra":true}}"#,
        )
        .unwrap();
        assert_eq!(partial.version, 99);
        assert_eq!(partial.search_text, "fox");
        assert_eq!(partial.filter.steps, "30");
        assert_eq!(partial.scope, SavedScope::All);
        assert_eq!(partial.tag_mode, TagMode::And);
    }

    #[test]
    fn malformed_or_non_object_json_errors() {
        assert!(SavedQueryPayload::from_json("not json").is_err());
        assert!(SavedQueryPayload::from_json("[1, 2, 3]").is_err());
        assert!(SavedQueryPayload::from_json("42").is_err());
    }
}
