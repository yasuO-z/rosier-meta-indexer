//! Opt-in Civitai model metadata client with `civitai.com` -> `civitai.red` fallback.
//!
//! Lives in the `parts` layer (zero `gpui`, `db`, or `library` imports).
//! Network requests are only performed when the caller explicitly invokes
//! `lookup_by_hash` after confirming the user opted in.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use anyhow::{Context, Result};
use serde_json::Value;
use ureq::tls::{RootCerts, TlsConfig, TlsProvider};

pub const PRIMARY_HOST: &str = "civitai.com";
pub const FALLBACK_HOST: &str = "civitai.red";

/// Cached metadata returned by Civitai's `/api/v1/model-versions/by-hash/{hash}` API.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CivitaiInfo {
    pub model_id: Option<i64>,
    pub version_id: Option<i64>,
    pub model_name: Option<String>,
    pub version_name: Option<String>,
    pub model_type: Option<String>,
    pub base_model: Option<String>,
    pub trained_words: Vec<String>,
    pub preview_url: Option<String>,
    pub preview_video: bool,
    pub preview_nsfw: bool,
    pub source_host: String,
    pub not_found: bool,
    pub tried_red: bool,
    pub queried_hash: Option<String>,
    pub synced_at: i64,
}

impl CivitaiInfo {
    pub fn is_matched(&self) -> bool {
        !self.not_found && self.model_id.is_some_and(|id| id > 0)
    }

    pub fn page_url(&self) -> Option<String> {
        let model_id = self.model_id.filter(|&id| id > 0)?;
        let host = if self.source_host.trim().is_empty() { PRIMARY_HOST } else { self.source_host.trim() };
        let url = match self.version_id.filter(|&vid| vid > 0) {
            Some(vid) => format!("https://{host}/models/{model_id}?modelVersionId={vid}"),
            None => format!("https://{host}/models/{model_id}"),
        };
        Some(url)
    }

    pub fn needs_retry(&self, norm_hash: &str) -> bool {
        (!self.tried_red && (self.not_found || self.preview_url.is_none()))
            || (norm_hash.len() == 64 && self.not_found && self.queried_hash.as_deref().map_or(0, str::len) < 64)
    }
}

/// Outcome of querying a single Civitai host for a model hash.
#[derive(Debug)]
pub enum HostOutcome {
    Found(Box<CivitaiInfo>),
    NotFound,
    Error(String),
}

/// Parses a Civitai model-version JSON response into `CivitaiInfo`.
pub fn parse_version_json(json: &str, source_host: &str, synced_at: i64) -> Result<CivitaiInfo> {
    let root: Value = serde_json::from_str(json).context("parsing Civitai model version JSON")?;
    let mut info = CivitaiInfo {
        version_id: root.get("id").and_then(Value::as_i64),
        model_id: root.get("modelId").and_then(Value::as_i64),
        version_name: opt_str(&root, "name"),
        base_model: opt_str(&root, "baseModel"),
        source_host: source_host.to_string(),
        synced_at,
        ..Default::default()
    };

    let mut seen_triggers: HashSet<String> = HashSet::new();
    for key in ["triggerWords", "trainedWords"] {
        if let Some(arr) = root.get(key).and_then(Value::as_array) {
            for item in arr {
                if let Some(raw) = item.as_str() {
                    for piece in raw.split(',').map(str::trim).filter(|s| !s.is_empty()) {
                        if seen_triggers.insert(piece.to_ascii_lowercase()) {
                            info.trained_words.push(piece.to_string());
                        }
                    }
                }
            }
        }
    }

    if let Some(model_obj) = root.get("model").and_then(Value::as_object) {
        info.model_name = model_obj.get("name").and_then(Value::as_str).map(str::to_string);
        info.model_type = model_obj.get("type").and_then(Value::as_str).map(str::to_string);
        if let Some(nsfw) = model_obj.get("nsfw").and_then(Value::as_bool) {
            info.preview_nsfw = nsfw;
        }
    }

    if let Some(images) = root.get("images").and_then(Value::as_array) {
        let mut fallback_video: Option<(String, bool)> = None;
        for img in images {
            let Some(url) = img.get("url").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()) else {
                continue;
            };
            let is_nsfw = img.get("nsfwLevel").and_then(Value::as_i64).is_some_and(|lvl| lvl >= 4);
            let url_low = url.to_ascii_lowercase();
            let path_part = url_low.split(['?', '#']).next().unwrap_or(&url_low);
            let is_video = img.get("type").and_then(Value::as_str).is_some_and(|t| t.eq_ignore_ascii_case("video"))
                || path_part.ends_with(".mp4")
                || path_part.ends_with(".webm")
                || path_part.ends_with(".mov")
                || path_part.ends_with(".mkv");

            if !is_video {
                info.preview_url = Some(url.to_string());
                info.preview_video = false;
                if is_nsfw {
                    info.preview_nsfw = true;
                }
                break;
            }
            if fallback_video.is_none() {
                fallback_video = Some((url.to_string(), is_nsfw));
            }
        }
        if info.preview_url.is_none()
            && let Some((url, nsfw)) = fallback_video
        {
            info.preview_url = Some(url);
            info.preview_video = true;
            if nsfw {
                info.preview_nsfw = true;
            }
        }
    }

    Ok(info)
}

fn opt_str(v: &Value, key: &str) -> Option<String> {
    v.get(key).and_then(Value::as_str).map(str::to_string)
}

/// Merges a primary `civitai.com` match with a `civitai.red` fallback match,
/// preferring primary text metadata and `civitai.red` preview media when present.
pub fn merge_results(primary: Option<CivitaiInfo>, mut fallback_red: CivitaiInfo) -> CivitaiInfo {
    let Some(p) = primary else {
        fallback_red.source_host = FALLBACK_HOST.to_string();
        fallback_red.tried_red = true;
        return fallback_red;
    };
    let use_red_preview = fallback_red.preview_url.as_deref().is_some_and(|s| !s.trim().is_empty());
    let source_host = if use_red_preview {
        FALLBACK_HOST.to_string()
    } else if p.source_host.is_empty() {
        PRIMARY_HOST.to_string()
    } else {
        p.source_host
    };
    let pick_str = |a: Option<String>, b: Option<String>| {
        if a.as_deref().is_some_and(|s| !s.trim().is_empty()) { a } else { b }
    };
    CivitaiInfo {
        model_id: if p.model_id.is_some_and(|id| id > 0) { p.model_id } else { fallback_red.model_id },
        version_id: if p.version_id.is_some_and(|id| id > 0) { p.version_id } else { fallback_red.version_id },
        model_name: pick_str(p.model_name, fallback_red.model_name),
        version_name: pick_str(p.version_name, fallback_red.version_name),
        model_type: pick_str(p.model_type, fallback_red.model_type),
        base_model: pick_str(p.base_model, fallback_red.base_model),
        trained_words: if !p.trained_words.is_empty() { p.trained_words } else { fallback_red.trained_words },
        preview_url: if use_red_preview { fallback_red.preview_url } else { p.preview_url },
        preview_video: if use_red_preview { fallback_red.preview_video } else { p.preview_video },
        preview_nsfw: p.preview_nsfw || fallback_red.preview_nsfw,
        source_host,
        not_found: false,
        tried_red: true,
        queried_hash: fallback_red.queried_hash.or(p.queried_hash),
        synced_at: fallback_red.synced_at.max(p.synced_at),
    }
}

/// Executes primary -> fallback lookup logic using caller-supplied `fetch`.
pub fn lookup_with_fallback<F>(norm_hash: &str, synced_at: i64, mut fetch: F) -> Result<CivitaiInfo, String>
where
    F: FnMut(&str, &str) -> HostOutcome,
{
    let (com_info, com_not_found, com_err) = match fetch(PRIMARY_HOST, norm_hash) {
        HostOutcome::Found(boxed) => {
            let mut info = *boxed;
            if info.preview_url.as_deref().is_some_and(|s| !s.trim().is_empty()) {
                info.queried_hash = Some(norm_hash.to_string());
                return Ok(info);
            }
            (Some(info), false, None)
        }
        HostOutcome::NotFound => (None, true, None),
        HostOutcome::Error(err) => (None, false, Some(err)),
    };

    let (red_info, red_not_found, red_err) = match fetch(FALLBACK_HOST, norm_hash) {
        HostOutcome::Found(info) => (Some(*info), false, None),
        HostOutcome::NotFound => (None, true, None),
        HostOutcome::Error(err) => (None, false, Some(err)),
    };

    if let Some(red) = red_info {
        let mut merged = merge_results(com_info, red);
        merged.tried_red = true;
        merged.queried_hash = Some(norm_hash.to_string());
        merged.synced_at = synced_at;
        return Ok(merged);
    }

    if let Some(mut primary) = com_info {
        primary.tried_red = true;
        primary.queried_hash = Some(norm_hash.to_string());
        primary.synced_at = synced_at;
        return Ok(primary);
    }

    if com_not_found && red_not_found {
        return Ok(CivitaiInfo {
            source_host: PRIMARY_HOST.to_string(),
            not_found: true,
            tried_red: true,
            queried_hash: Some(norm_hash.to_string()),
            synced_at,
            ..Default::default()
        });
    }

    Err(red_err.or(com_err).unwrap_or_else(|| "Civitai lookup failed".to_string()))
}

#[allow(deprecated, reason = "ring avoids aws-lc-rs C build and stays within deny.toml licenses")]
fn ensure_rustls_provider() {
    static INIT: OnceLock<()> = OnceLock::new();
    INIT.get_or_init(|| {
        let _ = rustls::crypto::ring::default_provider().install_default();
    });
}

fn agent() -> ureq::Agent {
    ensure_rustls_provider();
    let tls = TlsConfig::builder().provider(TlsProvider::Rustls).root_certs(RootCerts::PlatformVerifier).build();
    ureq::Agent::config_builder()
        .tls_config(tls)
        .timeout_global(Some(Duration::from_secs(25)))
        .http_status_as_error(false)
        .user_agent(concat!("rosier/", env!("CARGO_PKG_VERSION")))
        .build()
        .into()
}

/// Queries Civitai by model hash (`civitai.com`, automatically falling back to
/// `civitai.red` on 404, error, or missing preview). Never logs `api_key`.
pub fn lookup_by_hash(raw_hash: &str, api_key: Option<&str>, synced_at: i64) -> Result<CivitaiInfo, String> {
    let norm = raw_hash.trim().to_ascii_lowercase();
    if norm.is_empty() {
        return Err("hash is empty".to_string());
    }
    let key = api_key.map(str::trim).filter(|s| !s.is_empty());
    let client = agent();
    lookup_with_fallback(&norm, synced_at, |host, h| {
        let url = format!("https://{host}/api/v1/model-versions/by-hash/{h}");
        let mut req = client.get(&url);
        if let Some(k) = key {
            req = req.header("Authorization", &format!("Bearer {k}"));
        }
        let resp = match req.call() {
            Ok(r) => r,
            Err(e) => return HostOutcome::Error(format!("{host}: {e}")),
        };
        let status = resp.status().as_u16();
        if status == 404 {
            return HostOutcome::NotFound;
        }
        if !(200..300).contains(&status) {
            return HostOutcome::Error(format!("{host}: HTTP {status}"));
        }
        let body = match resp.into_body().read_to_string() {
            Ok(s) => s,
            Err(e) => return HostOutcome::Error(format!("{host}: reading body: {e}")),
        };
        match parse_version_json(&body, host, synced_at) {
            Ok(info) => HostOutcome::Found(Box::new(info)),
            Err(e) => HostOutcome::Error(format!("{host}: {e:#}")),
        }
    })
}

/// The most of a picture preview that is downloaded.
const PREVIEW_MAX_BYTES: usize = 16 << 20;
/// The most of a video preview that is temporarily downloaded to grab frame 0.
const VIDEO_PREVIEW_MAX_BYTES: usize = 32 << 20;
/// Maximum long edge (px) when extracting a still thumbnail from a preview video.
const VIDEO_THUMB_MAX_SIDE: u32 = 320;

/// Whether the preview of `info` is one to fetch (picture or video whose first
/// frame can be turned into a still thumbnail) and not hidden by `allow_nsfw`.
pub fn wants_preview(info: &CivitaiInfo, allow_nsfw: bool) -> bool {
    info.is_matched()
        && info.preview_url.as_deref().is_some_and(|u| u.starts_with("https://"))
        && (allow_nsfw || !info.preview_nsfw)
}

/// Rewrites a Civitai image CDN URL to request a lightweight still-frame JPEG
/// (`anim=false,transcode=true`) instead of downloading a full video.
pub fn still_preview_url(url: &str) -> Option<String> {
    let without_frag = url.split('#').next().unwrap_or(url);
    let base = without_frag.split('?').next().unwrap_or(without_frag);
    let rest = base.strip_prefix("https://")?;
    let (host, path) = rest.split_once('/')?;
    let host_low = host.to_ascii_lowercase();
    let is_civitai_image_cdn =
        host_low.starts_with("image") && (host_low.ends_with(".civitai.com") || host_low.ends_with(".civitai.red"));
    if !is_civitai_image_cdn {
        return None;
    }

    let segments: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
    if segments.len() < 3 {
        return None;
    }

    let (prefix, existing_params, raw_name) = if segments.len() >= 4 && segments[2].contains('=') {
        (&segments[..2], Some(segments[2]), segments[3..].join("/"))
    } else {
        (&segments[..2], None, segments[2..].join("/"))
    };

    let mut params: Vec<String> = vec!["anim=false".to_string(), "transcode=true".to_string()];
    let mut has_width = false;
    if let Some(p) = existing_params {
        for part in p.split(',').map(str::trim).filter(|s| !s.is_empty()) {
            let key = part.split('=').next().unwrap_or("").to_ascii_lowercase();
            if matches!(key.as_str(), "anim" | "transcode" | "original") {
                continue;
            }
            if key == "width" {
                has_width = true;
            }
            params.push(part.to_string());
        }
    }
    if !has_width {
        params.push("width=450".to_string());
    }

    let file_name = replace_video_ext_with_jpeg(&raw_name);
    Some(format!("https://{host}/{}/{}/{}/{file_name}", prefix[0], prefix[1], params.join(",")))
}

fn replace_video_ext_with_jpeg(name: &str) -> String {
    let lower = name.to_ascii_lowercase();
    for ext in [".mp4", ".webm", ".mov", ".mkv"] {
        if lower.ends_with(ext) {
            return format!("{}.jpeg", &name[..name.len() - ext.len()]);
        }
    }
    name.to_string()
}

/// Where the downloaded preview of `info` is kept in `dir`, one file for each
/// model version (falling back to model id when version id is absent).
pub fn preview_file(dir: &Path, info: &CivitaiInfo) -> Option<PathBuf> {
    if let Some(version) = info.version_id.filter(|&v| v > 0) {
        return Some(dir.join(format!("v{version}.img")));
    }
    let model = info.model_id.filter(|&m| m > 0)?;
    Some(dir.join(format!("m{model}.img")))
}

/// The downloaded preview of `info`, when there is one in `dir`.
pub fn cached_preview(dir: &Path, info: &CivitaiInfo) -> Option<PathBuf> {
    preview_file(dir, info).filter(|p| p.is_file())
}

fn is_valid_image(bytes: &[u8]) -> bool {
    !bytes.is_empty() && bytes.len() <= PREVIEW_MAX_BYTES && image::guess_format(bytes).is_ok()
}

fn looks_like_text_error(bytes: &[u8]) -> bool {
    let trimmed = bytes.iter().copied().skip_while(u8::is_ascii_whitespace).take(16).collect::<Vec<_>>();
    trimmed.starts_with(b"<") || trimmed.starts_with(b"{")
}

fn write_preview_file(dir: &Path, file: &Path, bytes: &[u8]) -> Result<(), String> {
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let tmp = file.with_extension("tmp");
    std::fs::write(&tmp, bytes).map_err(|e| e.to_string())?;
    std::fs::rename(&tmp, file).map_err(|e| e.to_string())?;
    Ok(())
}

/// Encodes a `Bgra` frame (from `mpv::grab_frame`) into PNG bytes in RGBA order.
fn bgra_to_png(frame: crate::pixels::Bgra) -> Result<Vec<u8>, String> {
    let mut pixels = frame.pixels;
    for px in pixels.as_chunks_mut::<4>().0 {
        px.swap(0, 2);
    }
    let img = image::RgbaImage::from_raw(frame.width, frame.height, pixels)
        .ok_or_else(|| "invalid frame dimensions".to_string())?;
    let mut out = Vec::new();
    img.write_to(&mut std::io::Cursor::new(&mut out), image::ImageFormat::Png)
        .map_err(|e| format!("encoding video thumbnail: {e}"))?;
    Ok(out)
}

/// Extracts the first frame of a video byte buffer as a PNG thumbnail via `libmpv`.
fn extract_video_frame_png(dir: &Path, bytes: &[u8]) -> Result<Vec<u8>, String> {
    static TMP_SEQ: AtomicU64 = AtomicU64::new(0);
    if !crate::mpv::can_load() {
        return Err("libmpv unavailable".to_string());
    }
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let ext = if bytes.starts_with(&[0x1A, 0x45, 0xDF, 0xA3]) { "webm" } else { "mp4" };
    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp_path = dir.join(format!("video-tmp-{}-{seq}.{ext}", std::process::id()));

    struct RemoveOnDrop(PathBuf);
    impl Drop for RemoveOnDrop {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
        }
    }

    std::fs::write(&tmp_path, bytes).map_err(|e| e.to_string())?;
    let _guard = RemoveOnDrop(tmp_path.clone());
    let frame = crate::mpv::grab_frame(&tmp_path, "0", VIDEO_THUMB_MAX_SIDE)
        .map_err(|e| format!("grabbing video frame: {e:#}"))?;
    bgra_to_png(frame)
}

/// Keeps the preview picture of `info` in `dir` using `fetch` (returns bytes for
/// a URL up to `max_bytes`) and `extract_video` (turns video bytes into PNG bytes).
/// Already kept previews are not fetched again. For video previews, tries a
/// lightweight Civitai CDN still-frame URL first before falling back to video
/// download + frame extraction.
pub fn store_preview_with_extractor(
    dir: &Path,
    info: &CivitaiInfo,
    allow_nsfw: bool,
    mut fetch: impl FnMut(&str, usize) -> Result<Vec<u8>, String>,
    mut extract_video: impl FnMut(&[u8]) -> Result<Vec<u8>, String>,
) -> Result<bool, String> {
    if !wants_preview(info, allow_nsfw) {
        return Ok(false);
    }
    let (Some(file), Some(url)) = (preview_file(dir, info), info.preview_url.as_deref()) else {
        return Ok(false);
    };
    if file.is_file() {
        return Ok(true);
    }

    let still_url = still_preview_url(url);

    // 1. For known video previews, try the lightweight CDN still-frame URL first.
    if info.preview_video
        && let Some(ref still) = still_url
        && let Ok(bytes) = fetch(still, PREVIEW_MAX_BYTES)
        && is_valid_image(&bytes)
    {
        write_preview_file(dir, &file, &bytes)?;
        return Ok(true);
    }

    // 2. Fetch the original preview URL.
    let max_bytes = if info.preview_video { VIDEO_PREVIEW_MAX_BYTES } else { PREVIEW_MAX_BYTES };
    let bytes = fetch(url, max_bytes)?;
    if bytes.is_empty() || bytes.len() > max_bytes {
        return Err(format!("{url}: preview empty or too large"));
    }
    if is_valid_image(&bytes) {
        write_preview_file(dir, &file, &bytes)?;
        return Ok(true);
    }

    // 3. Not a direct image (e.g. video or Civitai serving MP4/WebM under `.jpeg`):
    //    extract frame 0 via `libmpv` (skip obvious HTML/JSON error responses).
    if !looks_like_text_error(&bytes)
        && let Ok(png) = extract_video(&bytes)
        && is_valid_image(&png)
    {
        write_preview_file(dir, &file, &png)?;
        return Ok(true);
    }

    // 4. Last resort for URLs not flagged as video whose bytes were not an image
    //    (e.g. when libmpv is unavailable): try the CDN still-frame URL.
    if !info.preview_video
        && let Some(ref still) = still_url
        && let Ok(still_bytes) = fetch(still, PREVIEW_MAX_BYTES)
        && is_valid_image(&still_bytes)
    {
        write_preview_file(dir, &file, &still_bytes)?;
        return Ok(true);
    }

    Err(format!("{url}: not a picture"))
}

/// Keeps the preview picture of `info` in `dir` using `fetch`, which returns
/// the bytes behind a URL. Already kept previews are not fetched again. What
/// does not decode as a picture is not kept. Returns whether `info` has a kept
/// preview after the call.
#[cfg(test)]
pub fn store_preview(
    dir: &Path,
    info: &CivitaiInfo,
    allow_nsfw: bool,
    mut fetch: impl FnMut(&str) -> Result<Vec<u8>, String>,
) -> Result<bool, String> {
    store_preview_with_extractor(
        dir,
        info,
        allow_nsfw,
        |url, _| fetch(url),
        |_| Err("video extractor disabled".to_string()),
    )
}

/// Downloads the preview of `info` into `dir` (see `store_preview_with_extractor`).
/// The API key is for the API only and is not sent to the host of the picture.
pub fn download_preview(dir: &Path, info: &CivitaiInfo, allow_nsfw: bool) -> Result<bool, String> {
    let client = agent();
    store_preview_with_extractor(
        dir,
        info,
        allow_nsfw,
        |url, limit| {
            let resp = client.get(url).call().map_err(|e| format!("{url}: {e}"))?;
            let status = resp.status().as_u16();
            if !(200..300).contains(&status) {
                return Err(format!("{url}: HTTP {status}"));
            }
            resp.into_body()
                .with_config()
                .limit(limit as u64 + 1)
                .read_to_vec()
                .map_err(|e| format!("{url}: reading body: {e}"))
        },
        |video_bytes| extract_video_frame_png(dir, video_bytes),
    )
}

/// Path to the optional Civitai API key file stored beside the library database.
pub fn key_file(db_path: &Path) -> PathBuf {
    db_path.with_file_name("civitai_key")
}

/// Reads the saved Civitai API key (empty string if missing or unreadable).
pub fn read_api_key(db_path: &Path) -> String {
    std::fs::read_to_string(key_file(db_path)).map_or_default(|s| s.trim().to_string())
}

/// Persists (or removes when empty) the Civitai API key with owner-only permissions on Unix.
pub fn write_api_key(db_path: &Path, raw: &str) {
    let path = key_file(db_path);
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        let _ = std::fs::remove_file(path);
        return;
    }
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let tmp = path.with_extension("tmp");
    if std::fs::write(&tmp, trimmed.as_bytes()).is_ok() {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let _ = std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600));
        }
        let _ = std::fs::rename(&tmp, &path);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_version_json_extracts_fields_triggers_and_prefers_image_over_video() {
        let sample = [
            "{",
            "  \"id\": 222,",
            "  \"modelId\": 111,",
            "  \"name\": \"v2.0\",",
            "  \"baseModel\": \"SDXL 1.0\",",
            "  \"triggerWords\": [\"red fox, snow\"],",
            "  \"trainedWords\": [\"RED FOX\", \"winter\"],",
            "  \"model\": {\"name\": \"FoxMix\", \"type\": \"Checkpoint\", \"nsfw\": false},",
            "  \"images\": [",
            "    {\"url\": \"https://cdn.example/clip.mp4?token=1\", \"type\": \"image\", \"nsfwLevel\": 1},",
            "    {\"url\": \"https://cdn.example/pic.jpg\", \"type\": \"image\", \"nsfwLevel\": 8}",
            "  ]",
            "}",
        ]
        .join("\n");
        let info = parse_version_json(&sample, PRIMARY_HOST, 42).unwrap();
        assert_eq!(info.model_id, Some(111));
        assert_eq!(info.version_id, Some(222));
        assert_eq!(info.model_name.as_deref(), Some("FoxMix"));
        assert_eq!(info.version_name.as_deref(), Some("v2.0"));
        assert_eq!(info.model_type.as_deref(), Some("Checkpoint"));
        assert_eq!(info.base_model.as_deref(), Some("SDXL 1.0"));
        assert_eq!(info.trained_words, vec!["red fox", "snow", "winter"]);
        assert_eq!(info.preview_url.as_deref(), Some("https://cdn.example/pic.jpg"));
        assert!(!info.preview_video);
        assert!(info.preview_nsfw);
        assert_eq!(info.page_url().as_deref(), Some("https://civitai.com/models/111?modelVersionId=222"));
    }

    #[test]
    fn lookup_with_fallback_uses_primary_when_preview_present() {
        let mut called = Vec::new();
        let res = lookup_with_fallback("abcdef1234", 10, |host, _| {
            called.push(host.to_string());
            HostOutcome::Found(Box::new(CivitaiInfo {
                model_id: Some(1),
                model_name: Some("Primary".into()),
                preview_url: Some("https://img/a.png".into()),
                source_host: host.into(),
                ..Default::default()
            }))
        })
        .unwrap();
        assert_eq!(called, vec![PRIMARY_HOST]);
        assert_eq!(res.source_host, PRIMARY_HOST);
        assert!(!res.tried_red);
    }

    #[test]
    fn lookup_with_fallback_retries_red_on_404_error_or_missing_preview() {
        // Missing preview on primary -> merges preview from civitai.red.
        let merged = lookup_with_fallback("abcdef1234", 20, |host, _| {
            if host == PRIMARY_HOST {
                HostOutcome::Found(Box::new(CivitaiInfo {
                    model_id: Some(5),
                    model_name: Some("FoxMix".into()),
                    source_host: PRIMARY_HOST.into(),
                    ..Default::default()
                }))
            } else {
                HostOutcome::Found(Box::new(CivitaiInfo {
                    model_id: Some(5),
                    preview_url: Some("https://red/p.png".into()),
                    preview_nsfw: true,
                    source_host: FALLBACK_HOST.into(),
                    ..Default::default()
                }))
            }
        })
        .unwrap();
        assert_eq!(merged.model_name.as_deref(), Some("FoxMix"));
        assert_eq!(merged.preview_url.as_deref(), Some("https://red/p.png"));
        assert_eq!(merged.source_host, FALLBACK_HOST);
        assert!(merged.preview_nsfw);
        assert!(merged.tried_red);

        // Error on primary -> succeeds via civitai.red.
        let from_err = lookup_with_fallback("abcdef1234", 21, |host, _| {
            if host == PRIMARY_HOST {
                HostOutcome::Error("timeout".into())
            } else {
                HostOutcome::Found(Box::new(CivitaiInfo {
                    model_id: Some(9),
                    model_name: Some("RedOnly".into()),
                    preview_url: Some("https://red/only.png".into()),
                    source_host: FALLBACK_HOST.into(),
                    ..Default::default()
                }))
            }
        })
        .unwrap();
        assert_eq!(from_err.model_name.as_deref(), Some("RedOnly"));
        assert!(from_err.tried_red);
    }

    #[test]
    fn lookup_with_fallback_records_not_found_when_both_404() {
        let res = lookup_with_fallback("deadbeef00", 30, |_, _| HostOutcome::NotFound).unwrap();
        assert!(res.not_found);
        assert!(res.tried_red);
        assert!(!res.is_matched());
        assert_eq!(res.queried_hash.as_deref(), Some("deadbeef00"));
    }

    #[test]
    fn api_key_file_round_trip_and_clear() {
        let dir = crate::test_dir::TempDir::new("civitai-key");
        let db = dir.0.join("rosier.db");
        assert_eq!(read_api_key(&db), "");
        write_api_key(&db, "  secret-token  ");
        assert_eq!(read_api_key(&db), "secret-token");
        write_api_key(&db, "   ");
        assert_eq!(read_api_key(&db), "");
        assert!(!key_file(&db).exists());
    }

    #[test]
    fn previews_are_kept_once_per_version_and_only_when_wanted() {
        let dir = crate::test_dir::TempDir::new("civitai-preview");
        let mut png = Vec::new();
        image::RgbImage::new(2, 2).write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png).unwrap();
        let info = CivitaiInfo {
            model_id: Some(1),
            version_id: Some(7),
            preview_url: Some("https://image.civitai.com/x/width=450/a.jpeg".into()),
            ..Default::default()
        };
        assert_eq!(cached_preview(&dir.0, &info), None);
        let got = store_preview(&dir.0, &info, true, |url| {
            assert!(url.ends_with("a.jpeg"));
            Ok(png.clone())
        });
        assert_eq!(got, Ok(true));
        assert_eq!(cached_preview(&dir.0, &info), preview_file(&dir.0, &info));
        // Kept already: nothing is fetched.
        assert_eq!(store_preview(&dir.0, &info, true, |_| Err("fetched again".into())), Ok(true));

        // Not a picture: an error and nothing kept.
        let other = CivitaiInfo { version_id: Some(8), ..info.clone() };
        assert!(store_preview(&dir.0, &other, true, |_| Ok(b"<html>".to_vec())).is_err());
        assert_eq!(cached_preview(&dir.0, &other), None);

        // NSFW while hidden, plain http, and unmatched are not wanted; videos ARE wanted.
        let nsfw = CivitaiInfo { version_id: Some(9), preview_nsfw: true, ..info.clone() };
        assert_eq!(store_preview(&dir.0, &nsfw, false, |_| Err("no".into())), Ok(false));
        assert!(wants_preview(&nsfw, true));
        let video = CivitaiInfo { preview_video: true, ..info.clone() };
        assert!(wants_preview(&video, true));
        let http = CivitaiInfo { preview_url: Some("http://x/a.png".into()), ..info.clone() };
        assert!(!wants_preview(&http, true));
        assert!(!wants_preview(&CivitaiInfo { not_found: true, ..info.clone() }, true));

        // Falls back to model id when version id is missing.
        let no_ver = CivitaiInfo { version_id: None, model_id: Some(42), ..info };
        assert_eq!(preview_file(&dir.0, &no_ver), Some(dir.0.join("m42.img")));
    }

    #[test]
    fn still_preview_url_rewrites_civitai_cdn_urls_for_still_frame() {
        assert_eq!(
            still_preview_url("https://image.civitai.com/tok/uuid/transcode=true,width=450/clip.mp4").as_deref(),
            Some("https://image.civitai.com/tok/uuid/anim=false,transcode=true,width=450/clip.jpeg")
        );
        assert_eq!(
            still_preview_url("https://image.civitai.red/tok/uuid/original=true/clip.webm?v=1").as_deref(),
            Some("https://image.civitai.red/tok/uuid/anim=false,transcode=true,width=450/clip.jpeg")
        );
        assert_eq!(
            still_preview_url("https://image.civitai.com/tok/uuid/clip.mp4").as_deref(),
            Some("https://image.civitai.com/tok/uuid/anim=false,transcode=true,width=450/clip.jpeg")
        );
        assert_eq!(still_preview_url("https://example.com/clip.mp4"), None);
    }

    #[test]
    fn video_preview_prefers_cdn_still_then_falls_back_to_extractor() {
        let dir = crate::test_dir::TempDir::new("civitai-video-preview");
        let mut png = Vec::new();
        image::RgbImage::new(4, 4).write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png).unwrap();

        // 1. Video preview succeeds directly via CDN still-frame URL without calling extractor.
        let vid1 = CivitaiInfo {
            model_id: Some(10),
            version_id: Some(101),
            preview_url: Some("https://image.civitai.com/tok/uuid/width=450/demo.mp4".into()),
            preview_video: true,
            ..Default::default()
        };
        let mut requested = Vec::new();
        let res = store_preview_with_extractor(
            &dir.0,
            &vid1,
            true,
            |url, _| {
                requested.push(url.to_string());
                Ok(png.clone())
            },
            |_| Err("extractor should not be called".into()),
        );
        assert_eq!(res, Ok(true));
        assert_eq!(requested, vec!["https://image.civitai.com/tok/uuid/anim=false,transcode=true,width=450/demo.jpeg"]);
        assert!(cached_preview(&dir.0, &vid1).is_some());

        // 2. When CDN still fails, downloads video and extracts frame 0 via extractor.
        let vid2 = CivitaiInfo {
            model_id: Some(10),
            version_id: Some(102),
            preview_url: Some("https://image.civitai.com/tok/uuid/width=450/demo.mp4".into()),
            preview_video: true,
            ..Default::default()
        };
        let mut requested2 = Vec::new();
        let mut extracted = false;
        let res2 = store_preview_with_extractor(
            &dir.0,
            &vid2,
            true,
            |url, _| {
                requested2.push(url.to_string());
                if url.contains("anim=false") {
                    Err("HTTP 404".into())
                } else {
                    Ok(b"\x00\x00\x00\x18ftypmp42video".to_vec())
                }
            },
            |raw| {
                extracted = raw.ends_with(b"video");
                Ok(png.clone())
            },
        );
        assert_eq!(res2, Ok(true));
        assert!(extracted);
        assert_eq!(requested2.len(), 2);
        assert!(cached_preview(&dir.0, &vid2).is_some());

        // 3. Disguised video (`.jpeg` URL with preview_video=false returning MP4 bytes) extracts frame.
        let disguised = CivitaiInfo {
            model_id: Some(10),
            version_id: Some(103),
            preview_url: Some("https://image.civitai.com/tok/uuid/width=450/disguised.jpeg".into()),
            preview_video: false,
            ..Default::default()
        };
        let res3 = store_preview_with_extractor(
            &dir.0,
            &disguised,
            true,
            |_, _| Ok(b"\x00\x00\x00\x18ftypisom".to_vec()),
            |_| Ok(png.clone()),
        );
        assert_eq!(res3, Ok(true));
        assert!(cached_preview(&dir.0, &disguised).is_some());
    }

    #[test]
    fn bgra_to_png_preserves_rgb_channels() {
        // BGRA pixel: B=30, G=100, R=220, A=255 -> decoded RGBA must be (220, 100, 30, 255).
        let frame = crate::pixels::Bgra { width: 2, height: 1, pixels: vec![30, 100, 220, 255, 10, 20, 30, 255] };
        let png = bgra_to_png(frame).unwrap();
        let decoded = image::load_from_memory(&png).unwrap().to_rgba8();
        assert_eq!(decoded.get_pixel(0, 0).0, [220, 100, 30, 255]);
        assert_eq!(decoded.get_pixel(1, 0).0, [30, 20, 10, 255]);
    }

    #[test]
    fn extract_video_frame_png_works_on_real_clip_when_mpv_available() {
        if !crate::mpv::can_load() {
            return;
        }
        let dir = crate::test_dir::TempDir::new("civitai-mpv-frame");
        let clip_path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/clip.webm");
        let clip_bytes = std::fs::read(clip_path).unwrap();
        let png = extract_video_frame_png(&dir.0, &clip_bytes).unwrap();
        assert!(is_valid_image(&png));
        // Temporary video file must be cleaned up.
        assert_eq!(std::fs::read_dir(&dir.0).unwrap().count(), 0);
    }
}
