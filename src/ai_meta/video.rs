//! Video metadata extraction using libmpv (`metadata/list/*`) as primary and
//! optional `ffprobe` CLI fallback when installed.

use std::path::Path;
use std::process::Command;

use super::{Generation, ReadSource, ReadTiming, comfy, elapsed_us, formats};

const PRIORITY_TAGS: [&str; 5] = ["prompt", "comment", "description", "parameters", "workflow"];
const IGNORED_TAGS: [&str; 9] = [
    "major_brand",
    "minor_version",
    "compatible_brands",
    "encoder",
    "creation_time",
    "language",
    "handler_name",
    "vendor_id",
    "title",
];

pub(super) fn read_timed(
    path: &Path,
    ffprobe_fallback: bool,
    mut timing: Option<&mut ReadTiming>,
) -> Option<Generation> {
    if crate::mpv::can_load() {
        let t0 = timing.is_some().then(std::time::Instant::now);
        let probed = crate::mpv::probe_metadata(path);
        if let (Some(t), Some(start)) = (timing.as_deref_mut(), t0) {
            t.video_mpv_us += elapsed_us(start);
        }
        if let Ok(tags) = probed {
            let t0 = timing.is_some().then(std::time::Instant::now);
            let parsed = from_tags(&tags);
            if let (Some(t), Some(start)) = (timing.as_deref_mut(), t0) {
                t.parse_us += elapsed_us(start);
            }
            if let Some(g) = parsed {
                if let Some(t) = timing.as_deref_mut() {
                    t.source = ReadSource::VideoMpv;
                }
                return Some(g);
            }
        }
    }
    if ffprobe_fallback {
        let t0 = timing.is_some().then(std::time::Instant::now);
        let probed = ffprobe_tags(path);
        if let (Some(t), Some(start)) = (timing.as_deref_mut(), t0) {
            t.video_ffprobe_us += elapsed_us(start);
        }
        if let Some(tags) = probed {
            let t0 = timing.is_some().then(std::time::Instant::now);
            let parsed = from_tags(&tags);
            if let (Some(t), Some(start)) = (timing.as_deref_mut(), t0) {
                t.parse_us += elapsed_us(start);
            }
            if let Some(g) = parsed {
                if let Some(t) = timing {
                    t.source = ReadSource::VideoFfprobe;
                }
                return Some(g);
            }
        }
    }
    None
}

fn from_tags(tags: &[(String, String)]) -> Option<Generation> {
    for wanted in PRIORITY_TAGS {
        if let Some((_, val)) = tags.iter().find(|(k, _)| k.eq_ignore_ascii_case(wanted))
            && let Some(g) = parse_video_text(val)
        {
            return Some(g);
        }
    }
    for (k, v) in tags {
        if IGNORED_TAGS.iter().any(|ignored| k.eq_ignore_ascii_case(ignored)) {
            continue;
        }
        if let Some(g) = parse_video_text(v) {
            return Some(g);
        }
    }
    None
}

pub(crate) fn parse_video_text(raw: &str) -> Option<Generation> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed.starts_with('{') {
        if trimmed.contains("sui_image_params")
            && let Some(g) = formats::swarmui(trimmed)
        {
            return Some(g);
        }
        if let Some(g) = comfy::parse(trimmed) {
            return Some(g);
        }
    }
    if trimmed.starts_with("parameters:") || trimmed.starts_with("Parameters:") {
        return formats::a1111(trimmed);
    }
    if let Some(payload) = trimmed.strip_prefix("prompt:").or_else(|| trimmed.strip_prefix("Prompt:")) {
        let payload = payload.trim();
        if payload.starts_with('{') {
            return comfy::parse(payload);
        }
    }
    if formats::is_stable_diffusion(trimmed) {
        return formats::stable_diffusion(trimmed);
    }
    if trimmed.contains("Steps:") || trimmed.contains("Negative prompt:") {
        return formats::a1111(trimmed).filter(|g| g.settings.is_some());
    }
    None
}

fn ffprobe_tags(path: &Path) -> Option<Vec<(String, String)>> {
    let output = Command::new("ffprobe")
        .args(["-v", "quiet", "-print_format", "json", "-show_format", "-show_streams"])
        .arg(path)
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let root: serde_json::Value = serde_json::from_slice(&output.stdout).ok()?;
    let mut tags = Vec::new();
    let mut push_map = |map: &serde_json::Map<String, serde_json::Value>| {
        for (k, v) in map {
            if let Some(s) = v.as_str()
                && !s.trim().is_empty()
            {
                tags.push((k.clone(), s.to_string()));
            }
        }
    };
    if let Some(map) = root.get("format").and_then(|f| f.get("tags")).and_then(serde_json::Value::as_object) {
        push_map(map);
    }
    if let Some(streams) = root.get("streams").and_then(serde_json::Value::as_array) {
        for stream in streams {
            if let Some(map) = stream.get("tags").and_then(serde_json::Value::as_object) {
                push_map(map);
            }
        }
    }
    (!tags.is_empty()).then_some(tags)
}
