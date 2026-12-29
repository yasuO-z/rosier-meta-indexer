//! Offline local model management: folder scanning, hashing, local preview
//! discovery, `.safetensors` header metadata, and library usage matching.
//!
//! Lives in the `parts` layer (no `gpui`, `db`, or `library` imports).

pub mod civitai;
pub mod yaml;

use std::cmp::Reverse;
use std::collections::HashMap;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::UNIX_EPOCH;

use anyhow::{Context, Result};
use sha2::{Digest, Sha256};

pub const MODEL_EXTENSIONS: &[&str] = &["safetensors", "ckpt", "pt", "pth", "gguf"];

const MAX_SAFETENSORS_HEADER: u64 = 32 * 1024 * 1024;
const HASH_CHUNK_BYTES: usize = 1024 * 1024;

/// A user-configured folder holding local AI model files.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModelFolder {
    pub id: i64,
    pub path: PathBuf,
    pub category: Option<String>,
}

/// One scanned local model file and its cached hashes/metadata.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LocalModel {
    pub id: i64,
    pub folder_id: i64,
    pub path: PathBuf,
    pub filename: String,
    pub category: Option<String>,
    pub file_size: u64,
    pub mtime: i64,
    pub sha256: Option<String>,
    pub autov2: Option<String>,
    pub legacy_hash: Option<String>,
    pub preview_path: Option<PathBuf>,
    pub base_model: Option<String>,
    pub tags: Vec<String>,
}

/// Aggregated model usage row extracted from library metadata (`ai_meta` / ComfyUI).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LibraryModelUsage {
    pub name: Option<String>,
    pub hash: Option<String>,
    pub source: String,
    pub image_count: usize,
}

/// Whether `path` has a supported model file extension (case-insensitive).
pub fn is_model_file(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| MODEL_EXTENSIONS.iter().any(|cand| cand.eq_ignore_ascii_case(ext)))
}

/// Returns the first 10 lowercase hex chars (AutoV2) of a SHA256 digest.
pub fn autov2_of(sha256: &str) -> Option<String> {
    (sha256.len() >= 10).then(|| sha256[..10].to_ascii_lowercase())
}

/// Finds a local preview image next to `model_path` following DiffusionDeck's
/// precedence order.
pub fn find_local_preview(model_path: &Path) -> Option<PathBuf> {
    let dir = model_path.parent()?;
    let stem = model_path.file_stem()?.to_string_lossy();
    let full = model_path.file_name()?.to_string_lossy();
    let candidates = [
        format!("{stem}.preview.png"),
        format!("{stem}.preview.jpeg"),
        format!("{stem}.preview.jpg"),
        format!("{stem}.preview.webp"),
        format!("{stem}.png"),
        format!("{stem}.jpg"),
        format!("{stem}.jpeg"),
        format!("{stem}.webp"),
        format!("{full}.preview.png"),
        format!("{full}.png"),
    ];
    candidates.into_iter().map(|name| dir.join(name)).find(|p| p.is_file())
}

/// Reads a 64-character lowercase SHA256 hex digest from known sidecar JSON files
/// next to a model (`rgthree-info.json`, `.civitai.info`, `.cm-info.json`, `.json`).
pub fn read_sidecar_sha256(model_path: &Path) -> Option<String> {
    let dir = model_path.parent()?;
    let stem = model_path.file_stem()?.to_string_lossy();
    let full = model_path.file_name()?.to_string_lossy();
    let candidates = [
        format!("{full}.rgthree-info.json"),
        format!("{stem}.civitai.info"),
        format!("{stem}.cm-info.json"),
        format!("{stem}.json"),
    ];
    for name in candidates {
        let p = dir.join(name);
        let Ok(text) = std::fs::read_to_string(p) else { continue };
        let Ok(value) = serde_json::from_str::<serde_json::Value>(&text) else { continue };
        let Some(obj) = value.as_object() else { continue };
        if let Some(s) = obj.get("sha256").and_then(serde_json::Value::as_str).and_then(norm_sha256) {
            return Some(s);
        }
        if let Some(files) = obj.get("files").and_then(serde_json::Value::as_array) {
            for f in files {
                if let Some(s) = f
                    .get("hashes")
                    .and_then(|h| h.get("SHA256"))
                    .and_then(serde_json::Value::as_str)
                    .and_then(norm_sha256)
                {
                    return Some(s);
                }
            }
        }
    }
    None
}

fn norm_sha256(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    (trimmed.len() == 64 && trimmed.bytes().all(|b| b.is_ascii_hexdigit())).then(|| trimmed.to_ascii_lowercase())
}

/// Reads base model architecture and top 12 frequency tags from a `.safetensors`
/// file header (`__metadata__`).
pub fn read_safetensors_metadata(path: &Path) -> (Option<String>, Vec<String>) {
    let Ok(mut file) = File::open(path) else { return (None, Vec::new()) };
    let mut len_buf = [0u8; 8];
    if file.read_exact(&mut len_buf).is_err() {
        return (None, Vec::new());
    }
    let header_len = u64::from_le_bytes(len_buf);
    if header_len == 0 || header_len > MAX_SAFETENSORS_HEADER {
        return (None, Vec::new());
    }
    let mut header = vec![0u8; header_len as usize];
    if file.read_exact(&mut header).is_err() {
        return (None, Vec::new());
    }
    let Ok(value) = serde_json::from_slice::<serde_json::Value>(&header) else {
        return (None, Vec::new());
    };
    let Some(meta) = value.get("__metadata__").and_then(serde_json::Value::as_object) else {
        return (None, Vec::new());
    };

    let base_model =
        ["modelspec.architecture", "ss_base_model_version", "ss_sd_model_name"].into_iter().find_map(|key| {
            meta.get(key)
                .and_then(serde_json::Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
        });

    let mut tags = Vec::new();
    if let Some(raw_freq) = meta.get("ss_tag_frequency").and_then(serde_json::Value::as_str)
        && let Ok(serde_json::Value::Object(buckets)) = serde_json::from_str::<serde_json::Value>(raw_freq)
    {
        let mut counts: HashMap<String, i64> = HashMap::new();
        for bucket in buckets.values() {
            if let Some(map) = bucket.as_object() {
                for (tag, val) in map {
                    let trimmed = tag.trim();
                    if trimmed.is_empty() {
                        continue;
                    }
                    let count = val.as_i64().unwrap_or(1);
                    *counts.entry(trimmed.to_string()).or_insert(0) += count;
                }
            }
        }
        let mut sorted: Vec<(String, i64)> = counts.into_iter().collect();
        sorted
            .sort_by(|a, b| Reverse(a.1).cmp(&Reverse(b.1)).then_with(|| a.0.to_lowercase().cmp(&b.0.to_lowercase())));
        tags = sorted.into_iter().take(12).map(|(t, _)| t).collect();
    }

    (base_model, tags)
}

/// Computes the legacy A1111 8-hex checkpoint hash from bytes `0x100000..0x110000`.
pub fn compute_legacy_hash(path: &Path) -> Option<String> {
    let mut file = File::open(path).ok()?;
    let len = file.metadata().ok()?.len();
    if len < 0x11_0000 {
        return None;
    }
    file.seek(SeekFrom::Start(0x10_0000)).ok()?;
    let mut buf = vec![0u8; 0x1_0000];
    file.read_exact(&mut buf).ok()?;
    let digest = Sha256::digest(&buf);
    Some(hex_lower(&digest[..4]))
}

/// Computes a full SHA256 digest by streaming 1 MiB chunks. Returns `Ok(None)`
/// if `cancel` is set before completion.
pub fn compute_sha256(path: &Path, cancel: &AtomicBool) -> Result<Option<String>> {
    let mut file = File::open(path).with_context(|| format!("opening {}", path.display()))?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; HASH_CHUNK_BYTES];
    loop {
        if cancel.load(Ordering::Relaxed) {
            return Ok(None);
        }
        let n = file.read(&mut buf).with_context(|| format!("reading {}", path.display()))?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    let digest = hasher.finalize();
    Ok(Some(hex_lower(&digest)))
}

fn hex_lower(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        use std::fmt::Write as _;
        let _ = write!(out, "{b:02x}");
    }
    out
}

/// Scans `folder` recursively for model files, reusing cached hashes/metadata
/// from `existing` when `file_size` and `mtime` are unchanged.
pub fn scan_folder(
    folder: &ModelFolder,
    existing: &HashMap<PathBuf, LocalModel>,
    cancel: &AtomicBool,
) -> Vec<LocalModel> {
    if !folder.path.is_dir() {
        return Vec::new();
    }
    let mut found = Vec::new();
    for entry in jwalk::WalkDir::new(&folder.path)
        .skip_hidden(false)
        .follow_links(false)
        .parallelism(jwalk::Parallelism::Serial)
        .into_iter()
        .flatten()
    {
        if cancel.load(Ordering::Relaxed) {
            break;
        }
        if !entry.file_type().is_file() {
            continue;
        }
        let path = entry.path();
        if !is_model_file(&path) {
            continue;
        }
        let Ok(meta) = std::fs::metadata(&path) else { continue };
        let file_size = meta.len();
        let mtime =
            meta.modified().ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map_or(0, |d| d.as_secs() as i64);
        let filename = path.file_stem().map_or_default(|s| s.to_string_lossy().into_owned());
        let preview_path = find_local_preview(&path);

        let record = match existing.get(&path) {
            Some(cached) if cached.file_size == file_size && cached.mtime == mtime => LocalModel {
                id: cached.id,
                folder_id: folder.id,
                path,
                filename,
                category: folder.category.clone(),
                file_size,
                mtime,
                sha256: cached.sha256.clone(),
                autov2: cached.autov2.clone(),
                legacy_hash: cached.legacy_hash.clone(),
                preview_path,
                base_model: cached.base_model.clone(),
                tags: cached.tags.clone(),
            },
            _ => {
                let sha256 = read_sidecar_sha256(&path);
                let autov2 = sha256.as_deref().and_then(autov2_of);
                let legacy_hash = compute_legacy_hash(&path);
                let is_safetensors =
                    path.extension().and_then(|e| e.to_str()).is_some_and(|e| e.eq_ignore_ascii_case("safetensors"));
                let (base_model, tags) =
                    if is_safetensors { read_safetensors_metadata(&path) } else { (None, Vec::new()) };
                LocalModel {
                    id: 0,
                    folder_id: folder.id,
                    path,
                    filename,
                    category: folder.category.clone(),
                    file_size,
                    mtime,
                    sha256,
                    autov2,
                    legacy_hash,
                    preview_path,
                    base_model,
                    tags,
                }
            }
        };
        found.push(record);
    }
    found.sort_by(|a, b| a.filename.to_lowercase().cmp(&b.filename.to_lowercase()).then_with(|| a.path.cmp(&b.path)));
    found
}

/// Whether `model` corresponds to a library usage row by hash or filename.
pub fn model_matches_usage(model: &LocalModel, usage: &LibraryModelUsage) -> bool {
    if let Some(h) = usage.hash.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        let h_low = h.to_ascii_lowercase();
        if model.autov2.as_deref().is_some_and(|a| a.eq_ignore_ascii_case(&h_low))
            || model.legacy_hash.as_deref().is_some_and(|l| l.eq_ignore_ascii_case(&h_low))
            || model.sha256.as_deref().is_some_and(|s| s.to_ascii_lowercase().starts_with(&h_low))
        {
            return true;
        }
    }
    if let Some(name) = usage.name.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        let usage_path = Path::new(name);
        let usage_stem = usage_path.file_stem().map(|s| s.to_string_lossy().to_ascii_lowercase());
        let usage_file = usage_path.file_name().map(|s| s.to_string_lossy().to_ascii_lowercase());
        let model_file = model.path.file_name().map(|s| s.to_string_lossy().to_ascii_lowercase());
        if usage_stem.as_deref().is_some_and(|s| s == model.filename.to_ascii_lowercase())
            || (usage_file.is_some() && usage_file == model_file)
        {
            return true;
        }
    }
    false
}

/// Total library image/video count across all usage entries matching `model`.
pub fn usage_count_for(model: &LocalModel, usages: &[LibraryModelUsage]) -> usize {
    usages.iter().filter(|u| model_matches_usage(model, u)).map(|u| u.image_count).sum()
}

/// Finds the first local model matching `usage`.
pub fn match_local_for_usage<'a>(usage: &LibraryModelUsage, locals: &'a [LocalModel]) -> Option<&'a LocalModel> {
    locals.iter().find(|m| model_matches_usage(m, usage))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write_safetensors(path: &Path, meta_json: &str) {
        let header = format!(r#"{{"__metadata__":{meta_json}}}"#);
        let bytes = header.as_bytes();
        let mut out = Vec::with_capacity(8 + bytes.len() + 16);
        out.extend_from_slice(&(bytes.len() as u64).to_le_bytes());
        out.extend_from_slice(bytes);
        out.extend_from_slice(&[0u8; 16]);
        std::fs::write(path, out).unwrap();
    }

    #[test]
    fn compute_sha256_matches_known_digest_and_supports_cancel() {
        let dir = crate::test_dir::TempDir::new("model-sha256");
        let file = dir.0.join("abc.safetensors");
        std::fs::write(&file, b"abc").unwrap();

        let cancel = AtomicBool::new(false);
        let digest = compute_sha256(&file, &cancel).unwrap().unwrap();
        assert_eq!(digest, "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
        assert_eq!(autov2_of(&digest).as_deref(), Some("ba7816bf8f"));

        cancel.store(true, Ordering::Relaxed);
        assert_eq!(compute_sha256(&file, &cancel).unwrap(), None);
    }

    #[test]
    fn reads_safetensors_metadata_preview_and_sidecar_sha256() {
        let dir = crate::test_dir::TempDir::new("model-meta");
        let model = dir.0.join("fox_lora.safetensors");
        let meta = r#"{"modelspec.architecture":"SDXL","ss_tag_frequency":"{\"bucket1\":{\"fox\":5,\"snow\":2},\"bucket2\":{\"fox\":3,\"winter\":4}}"}"#;
        write_safetensors(&model, meta);
        let (base, tags) = read_safetensors_metadata(&model);
        assert_eq!(base.as_deref(), Some("SDXL"));
        assert_eq!(tags, vec!["fox", "winter", "snow"]);

        // Preview precedence: .preview.png beats .png.
        std::fs::write(dir.0.join("fox_lora.png"), b"p1").unwrap();
        std::fs::write(dir.0.join("fox_lora.preview.png"), b"p2").unwrap();
        assert_eq!(find_local_preview(&model), Some(dir.0.join("fox_lora.preview.png")));

        // Sidecar SHA256.
        let sha = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
        std::fs::write(
            dir.0.join("fox_lora.civitai.info"),
            format!(r#"{{"files":[{{"hashes":{{"SHA256":"{}"}}}}]}}"#, sha.to_ascii_uppercase()),
        )
        .unwrap();
        assert_eq!(read_sidecar_sha256(&model).as_deref(), Some(sha));
    }

    #[test]
    fn scan_folder_reuses_cached_hashes_when_unchanged() {
        let dir = crate::test_dir::TempDir::new("model-scan");
        let file = dir.0.join("base.safetensors");
        write_safetensors(&file, r#"{"ss_base_model_version":"SD 1.5"}"#);
        let folder = ModelFolder { id: 1, path: dir.0.clone(), category: Some("checkpoints".into()) };
        let cancel = AtomicBool::new(false);

        let first = scan_folder(&folder, &HashMap::new(), &cancel);
        assert_eq!(first.len(), 1);
        assert_eq!(first[0].base_model.as_deref(), Some("SD 1.5"));

        // Inject a cached sha256 and confirm unchanged size+mtime keeps it.
        let mut cached = first[0].clone();
        cached.id = 42;
        cached.sha256 = Some("a".repeat(64));
        cached.autov2 = Some("a".repeat(10));
        let mut existing = HashMap::new();
        existing.insert(file.clone(), cached);
        let second = scan_folder(&folder, &existing, &cancel);
        assert_eq!(second[0].id, 42);
        assert_eq!(second[0].autov2.as_deref(), Some("aaaaaaaaaa"));

        // Changing file size invalidates cached hash.
        std::fs::write(&file, b"tiny-new-content").unwrap();
        let third = scan_folder(&folder, &existing, &cancel);
        assert_eq!(third[0].sha256, None);
        assert_eq!(third[0].autov2, None);
    }

    #[test]
    fn usage_matching_supports_hash_and_filename_stem() {
        let local = LocalModel {
            id: 1,
            folder_id: 1,
            path: PathBuf::from("/models/cyber_v2.safetensors"),
            filename: "cyber_v2".into(),
            category: Some("checkpoints".into()),
            file_size: 100,
            mtime: 1,
            sha256: Some("abcdef1234567890".repeat(4)),
            autov2: Some("abcdef1234".into()),
            legacy_hash: Some("deadbeef".into()),
            preview_path: None,
            base_model: None,
            tags: Vec::new(),
        };
        let usages = vec![
            LibraryModelUsage { name: None, hash: Some("abcdef1234".into()), source: "A1111".into(), image_count: 3 },
            LibraryModelUsage {
                name: Some("cyber_v2.safetensors".into()),
                hash: None,
                source: "ComfyUI".into(),
                image_count: 5,
            },
            LibraryModelUsage {
                name: Some("other.safetensors".into()),
                hash: Some("9999999999".into()),
                source: "A1111".into(),
                image_count: 7,
            },
        ];
        assert_eq!(usage_count_for(&local, &usages), 8);
        assert!(match_local_for_usage(&usages[0], std::slice::from_ref(&local)).is_some());
        assert!(match_local_for_usage(&usages[2], std::slice::from_ref(&local)).is_none());
    }
}
