//! Hand-written parser for ComfyUI `extra_model_paths.yaml`.
//!
//! Port of DiffusionDeck's `ComfyExtraModelPathsParser.cs`: no external YAML
//! crate needed, supports sections, `base_path`, multiline block scalars (`|`,
//! `>`), YAML sequence items (`- path`), inline comments, quoting, and `~`
//! home expansion.

use std::collections::HashSet;
use std::path::{Component, Path, PathBuf};

use anyhow::{Context, Result};

/// One discovered model directory entry from `extra_model_paths.yaml`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExtraModelPath {
    pub section: String,
    pub category: String,
    pub path: PathBuf,
    pub exists: bool,
}

const NON_MODEL_CATEGORIES: &[&str] = &["base_path", "is_default", "custom_nodes", "datasets", "configs"];

/// Primary model categories pre-selected by default on YAML import (matching DiffusionDeck).
pub const CORE_MODEL_CATEGORIES: &[&str] = &["checkpoints", "diffusion_models", "unet", "loras"];

/// Whether `category` is one of the core checkpoint/LoRA model categories.
pub fn is_core_category(category: &str) -> bool {
    CORE_MODEL_CATEGORIES.iter().any(|c| c.eq_ignore_ascii_case(category))
}

fn is_non_model_category(key: &str) -> bool {
    NON_MODEL_CATEGORIES.iter().any(|c| c.eq_ignore_ascii_case(key))
}

/// Reads and parses a ComfyUI `extra_model_paths.yaml` file.
pub fn parse_file(path: &Path) -> Result<Vec<ExtraModelPath>> {
    let expanded = expand_home(&path.to_string_lossy());
    let full = if expanded.is_absolute() {
        expanded
    } else {
        std::env::current_dir().map(|cwd| cwd.join(&expanded)).unwrap_or(expanded)
    };
    let full = normalize_path(&full);
    let content = std::fs::read_to_string(&full).with_context(|| format!("reading {}", full.display()))?;
    let base = full.parent();
    Ok(parse_content(&content, base))
}

type YamlSection = (String, Option<String>, Vec<(String, Vec<String>)>);

/// Parses raw `extra_model_paths.yaml` content, resolving relative paths
/// against each section's `base_path` or `fallback_base_dir`.
pub fn parse_content(content: &str, fallback_base_dir: Option<&Path>) -> Vec<ExtraModelPath> {
    let mut sections: Vec<YamlSection> = Vec::new();
    let mut current_section: Option<String> = None;
    let mut current_base: Option<String> = None;
    let mut current_items: Vec<(String, Vec<String>)> = Vec::new();

    let mut current_key_indent: isize = -1;
    let mut in_multiline = false;
    let mut has_active_list = false;

    let flush_section = |sections: &mut Vec<YamlSection>,
                         sec: &mut Option<String>,
                         base: &mut Option<String>,
                         items: &mut Vec<(String, Vec<String>)>,
                         key_indent: &mut isize,
                         multiline: &mut bool,
                         active: &mut bool| {
        if let Some(name) = sec.take() {
            sections.push((name, base.take(), std::mem::take(items)));
        } else {
            *base = None;
            items.clear();
        }
        *key_indent = -1;
        *multiline = false;
        *active = false;
    };

    let normalized = content.replace("\r\n", "\n").replace('\r', "\n");
    for raw_line in normalized.split('\n') {
        if raw_line.trim().is_empty() {
            continue;
        }
        let indent = count_leading_spaces(raw_line) as isize;
        let trimmed = raw_line.trim();
        if trimmed.starts_with('#') {
            continue;
        }

        // Multiline block scalar continuation (|, |-, |+, >, >-, >+).
        if in_multiline && has_active_list {
            if indent > current_key_indent {
                let value = strip_inline_comment(trimmed);
                if !value.trim().is_empty()
                    && let Some((_, list)) = current_items.last_mut()
                {
                    list.push(unquote(value.trim()).to_string());
                }
                continue;
            }
            in_multiline = false;
        }

        // YAML sequence item (- path/to/dir) under the active key.
        if has_active_list
            && indent >= current_key_indent
            && let Some(item) = trimmed.strip_prefix("- ")
        {
            let value = strip_inline_comment(item.trim());
            if !value.trim().is_empty()
                && let Some((_, list)) = current_items.last_mut()
            {
                list.push(unquote(value.trim()).to_string());
            }
            continue;
        }

        // Top-level section header (indent == 0, e.g. `stability_matrix:`).
        if indent == 0 {
            if let Some((head, _)) = trimmed.split_once(':') {
                flush_section(
                    &mut sections,
                    &mut current_section,
                    &mut current_base,
                    &mut current_items,
                    &mut current_key_indent,
                    &mut in_multiline,
                    &mut has_active_list,
                );
                let name = unquote(head.trim());
                if !name.is_empty() {
                    current_section = Some(name.to_string());
                }
            }
            continue;
        }

        if current_section.is_none() {
            continue;
        }

        let Some(sep) = find_kv_separator(trimmed) else {
            continue;
        };
        let key = unquote(trimmed[..sep].trim());
        let rest = strip_inline_comment(trimmed[sep + 1..].trim()).trim();

        current_key_indent = indent;
        in_multiline = false;
        has_active_list = false;

        if key.eq_ignore_ascii_case("base_path") {
            if !rest.is_empty() && !is_block_scalar(rest) {
                current_base = Some(unquote(rest).to_string());
            }
            continue;
        }
        if is_non_model_category(key) {
            continue;
        }

        let mut paths = Vec::new();
        if is_block_scalar(rest) {
            in_multiline = true;
        } else if !rest.is_empty() {
            paths.push(unquote(rest).to_string());
        }
        current_items.push((key.to_string(), paths));
        has_active_list = true;
    }

    flush_section(
        &mut sections,
        &mut current_section,
        &mut current_base,
        &mut current_items,
        &mut current_key_indent,
        &mut in_multiline,
        &mut has_active_list,
    );

    let mut seen: HashSet<String> = HashSet::new();
    let mut results = Vec::new();

    for (section, section_base, items) in sections {
        let resolved_base = match section_base.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            Some(bp) => {
                let expanded = expand_home(bp);
                if expanded.is_absolute() {
                    Some(normalize_path(&expanded))
                } else if let Some(fb) = fallback_base_dir {
                    Some(normalize_path(&fb.join(expanded)))
                } else {
                    Some(normalize_path(&expanded))
                }
            }
            None => fallback_base_dir.map(normalize_path),
        };

        for (category, raw_paths) in items {
            for raw in raw_paths {
                let raw = raw.trim();
                if raw.is_empty() {
                    continue;
                }
                let expanded = expand_home(raw);
                let resolved = if expanded.is_absolute() {
                    normalize_path(&expanded)
                } else if let Some(base) = &resolved_base {
                    normalize_path(&base.join(expanded))
                } else {
                    normalize_path(&expanded)
                };
                let dedup = if cfg!(windows) {
                    format!("{}|{}", category.to_ascii_lowercase(), resolved.to_string_lossy().to_ascii_lowercase())
                } else {
                    format!("{}|{}", category.to_ascii_lowercase(), resolved.to_string_lossy())
                };
                if seen.insert(dedup) {
                    let exists = resolved.is_dir();
                    results.push(ExtraModelPath {
                        section: section.clone(),
                        category: category.clone(),
                        path: resolved,
                        exists,
                    });
                }
            }
        }
    }

    results
}

fn count_leading_spaces(line: &str) -> usize {
    let mut count = 0;
    for ch in line.chars() {
        match ch {
            ' ' => count += 1,
            '\t' => count += 4,
            _ => break,
        }
    }
    count
}

fn find_kv_separator(trimmed: &str) -> Option<usize> {
    let mut in_single = false;
    let mut in_double = false;
    for (idx, ch) in trimmed.char_indices() {
        match ch {
            '\'' if !in_double => in_single = !in_single,
            '"' if !in_single => in_double = !in_double,
            ':' if !in_single && !in_double => {
                let next = trimmed[idx + 1..].chars().next();
                if next.is_none_or(char::is_whitespace) {
                    return (idx > 0).then_some(idx);
                }
            }
            _ => {}
        }
    }
    None
}

fn strip_inline_comment(text: &str) -> &str {
    let mut in_single = false;
    let mut in_double = false;
    let mut prev_ws = true;
    for (idx, ch) in text.char_indices() {
        match ch {
            '\'' if !in_double => {
                in_single = !in_single;
                prev_ws = false;
            }
            '"' if !in_single => {
                in_double = !in_double;
                prev_ws = false;
            }
            '#' if !in_single && !in_double && prev_ws => return text[..idx].trim_end(),
            c => prev_ws = c.is_whitespace(),
        }
    }
    text
}

fn is_block_scalar(rest: &str) -> bool {
    matches!(rest, "|" | "|-" | "|+" | ">" | ">-" | ">+")
}

fn unquote(value: &str) -> &str {
    let bytes = value.as_bytes();
    if bytes.len() >= 2
        && ((bytes[0] == b'"' && bytes[bytes.len() - 1] == b'"')
            || (bytes[0] == b'\'' && bytes[bytes.len() - 1] == b'\''))
    {
        &value[1..value.len() - 1]
    } else {
        value
    }
}

fn expand_home(path: &str) -> PathBuf {
    if path == "~" || path.starts_with("~/") || path.starts_with("~\\") {
        let home = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE"));
        if let Some(home) = home {
            let home_path = PathBuf::from(home);
            return if path.len() == 1 { home_path } else { home_path.join(&path[2..]) };
        }
    }
    PathBuf::from(path)
}

/// Lexically normalizes `.` and `..` without touching the filesystem.
pub(crate) fn normalize_path(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                if !matches!(out.components().next_back(), Some(Component::RootDir | Component::Prefix(_))) {
                    out.pop();
                }
            }
            other => out.push(other.as_os_str()),
        }
    }
    if out.as_os_str().is_empty() { PathBuf::from(".") } else { out }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_sections_base_path_multiline_sequences_and_ignores_non_models() {
        let yaml = [
            "# Top comment",
            "comfyui:",
            "  base_path: /models/root",
            "  is_default: true",
            "  custom_nodes: custom_nodes",
            "  datasets: datasets",
            "  configs: configs",
            "  checkpoints: |",
            "    models/checkpoints # main checkpoints",
            "    \"extra/ckpts\"",
            "  loras:",
            "    - models/loras",
            "    - '/abs/loras'",
            "  # Duplicate should be ignored",
            "  unet: models/unet",
            "second:",
            "  checkpoints: relative_ckpts/../final_ckpts",
            "  unet: /models/root/models/unet",
        ]
        .join("\n");
        let entries = parse_content(&yaml, Some(Path::new("/fallback")));
        let summary: Vec<(&str, &str, String)> = entries
            .iter()
            .map(|e| (e.section.as_str(), e.category.as_str(), e.path.to_string_lossy().replace('\\', "/")))
            .collect();
        assert_eq!(
            summary,
            vec![
                ("comfyui", "checkpoints", "/models/root/models/checkpoints".into()),
                ("comfyui", "checkpoints", "/models/root/extra/ckpts".into()),
                ("comfyui", "loras", "/models/root/models/loras".into()),
                ("comfyui", "loras", "/abs/loras".into()),
                ("comfyui", "unet", "/models/root/models/unet".into()),
                ("second", "checkpoints", "/fallback/final_ckpts".into()),
            ]
        );
    }

    #[test]
    fn checks_existence_on_disk() {
        let dir = crate::test_dir::TempDir::new("yaml-exists");
        let existing = dir.0.join("checkpoints");
        std::fs::create_dir_all(&existing).unwrap();
        let yaml = "test:\n  checkpoints: |\n    checkpoints\n    missing_dir\n";
        let entries = parse_content(yaml, Some(&dir.0));
        assert_eq!(entries.len(), 2);
        assert!(entries[0].exists);
        assert!(!entries[1].exists);
    }

    #[test]
    fn recognizes_core_model_categories_case_insensitively() {
        assert!(is_core_category("checkpoints"));
        assert!(is_core_category("LoRAs"));
        assert!(is_core_category("diffusion_models"));
        assert!(is_core_category("UNET"));
        assert!(!is_core_category("vae"));
        assert!(!is_core_category("controlnet"));
    }
}
