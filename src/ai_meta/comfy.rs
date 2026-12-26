//! ComfyUI API graph and UI workflow (including Animated WebP) parser.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::LazyLock;

use super::{ComfyNode, Generation, formats, plain};

static NODE_PROPS: LazyLock<HashMap<String, Vec<String>>> =
    LazyLock::new(|| serde_json::from_str(include_str!("../../assets/comfy_nodes.json")).unwrap_or_default());

#[cfg(test)]
std::thread_local! {
    pub(super) static WALKED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Parses either a ComfyUI API prompt graph or a UI workflow (`nodes` array).
pub(super) fn parse(raw: &str) -> Option<Generation> {
    let sanitized = if raw.contains("NaN") { raw.replace("NaN", "null") } else { raw.to_string() };
    let mut value: serde_json::Value = serde_json::from_str(&sanitized).ok()?;
    // Unwrap `{"prompt": ...}` or `{"workflow": ...}` envelope used by JPEG/WebP/video.
    if let Some(obj) = value.as_object()
        && let Some(inner) = obj.get("prompt").or_else(|| obj.get("workflow"))
    {
        value = inner.clone();
    }
    if let Some(inner_str) = value.as_str() {
        let s = inner_str.trim();
        if s.is_empty() {
            return None;
        }
        value = serde_json::from_str(s).ok()?;
    }
    let is_ui_workflow = value.get("nodes").is_some_and(serde_json::Value::is_array);
    let mut g = if is_ui_workflow { parse_ui_workflow(&value)? } else { parse_api_graph(&value)? };
    g.workflow_json = Some(sanitized);
    Some(g)
}

fn parse_ui_workflow(root: &serde_json::Value) -> Option<Generation> {
    let arr = root.get("nodes")?.as_array()?;
    let mut nodes = Vec::new();
    let mut prompts = Vec::new();
    let mut g = Generation { tool: "ComfyUI".to_string(), ..Default::default() };

    for node in arr {
        let Some(obj) = node.as_object() else { continue };
        let Some(name) = obj.get("type").and_then(|v| v.as_str()) else { continue };
        let node_id = match obj.get("id") {
            Some(serde_json::Value::Number(n)) => n.to_string(),
            Some(serde_json::Value::String(s)) => s.clone(),
            _ => continue,
        };
        let mut properties = Vec::new();
        if let (Some(prop_names), Some(serde_json::Value::Array(widgets))) =
            (NODE_PROPS.get(name), obj.get("widgets_values"))
        {
            for (prop_name, val) in prop_names.iter().zip(widgets.iter()) {
                let text = match val {
                    serde_json::Value::String(s) => s.clone(),
                    serde_json::Value::Number(n) => n.to_string(),
                    serde_json::Value::Bool(b) => b.to_string(),
                    _ => continue,
                };
                if g.steps.is_none() && prop_name == "steps" {
                    g.steps = text.parse().ok();
                } else if g.seed.is_none() && prop_name == "seed" {
                    g.seed = text.parse().ok();
                } else if g.cfg_scale.is_none() && prop_name == "cfg" {
                    g.cfg_scale = text.parse().ok();
                } else if g.sampler.is_none() && prop_name == "sampler_name" && !text.is_empty() {
                    g.sampler = Some(text.clone());
                } else if g.model.is_none()
                    && matches!(prop_name.as_str(), "ckpt_name" | "unet_name" | "model_name")
                    && !text.is_empty()
                {
                    g.model = Some(text.clone());
                } else if prop_name == "text" && name.contains("CLIPTextEncode") && !text.trim().is_empty() {
                    prompts.push(text.trim().to_string());
                }
                properties.push((prop_name.clone(), text));
            }
        }
        nodes.push(ComfyNode { node_id, name: name.to_string(), properties });
    }
    if nodes.is_empty() {
        return None;
    }
    g.prompt = prompts.join("\n");
    g.settings = formats::build_settings_line(&g);
    g.nodes = nodes;
    Some(g)
}

fn parse_api_graph(root: &serde_json::Value) -> Option<Generation> {
    let nodes_map = root.as_object()?;
    let mut extracted_nodes = Vec::new();
    for (id, val) in nodes_map {
        let Some(obj) = val.as_object() else { continue };
        let name = obj.get("class_type").and_then(|v| v.as_str()).unwrap_or_default().to_string();
        let mut properties = Vec::new();
        if let Some(inputs) = obj.get("inputs").and_then(|v| v.as_object()) {
            for (k, v) in inputs {
                let text = match v {
                    serde_json::Value::String(s) => s.clone(),
                    serde_json::Value::Number(n) => n.to_string(),
                    serde_json::Value::Bool(b) => b.to_string(),
                    _ => continue,
                };
                properties.push((k.clone(), text));
            }
        }
        if !name.is_empty() || !properties.is_empty() {
            extracted_nodes.push(ComfyNode { node_id: id.clone(), name, properties });
        }
    }

    let is_sampler = |n: &serde_json::Value| {
        let i = &n["inputs"];
        i.get("positive").is_some() && i.get("negative").is_some() && i.get("model").is_some()
            || n["class_type"].as_str().is_some_and(|c| c.contains("Sampler")) && i.get("positive").is_some()
    };
    let sampler = saved_sampler(nodes_map, &is_sampler)
        .or_else(|| {
            let mut ids: Vec<&String> = nodes_map.keys().filter(|k| is_sampler(&nodes_map[*k])).collect();
            ids.sort_by_key(|k| k.parse::<u64>().unwrap_or(u64::MAX));
            ids.first().map(|k| &nodes_map[*k])
        })
        .or_else(|| {
            nodes_map.values().find(|n| n["inputs"].get("positive").is_some() && n["inputs"].get("negative").is_some())
        });

    let mut g = Generation { tool: "ComfyUI".to_string(), nodes: extracted_nodes, ..Default::default() };

    if let Some(sampler_node) = sampler {
        let inputs = &sampler_node["inputs"];
        g.prompt = texts(nodes_map, &inputs["positive"]).join("\n");
        let neg = texts(nodes_map, &inputs["negative"]).join("\n");
        g.negative = (!neg.is_empty()).then_some(neg);
        let scalar = |key: &str| inputs.get(key).filter(|v| !v.is_array() && !v.is_null());
        g.steps = scalar("steps").and_then(|v| v.as_i64().or_else(|| v.as_f64().map(|f| f as i64)));
        g.sampler = scalar("sampler_name").map(plain).filter(|s| !s.is_empty());
        g.seed = scalar("seed").and_then(|v| v.as_i64().or_else(|| v.as_u64().and_then(|u| i64::try_from(u).ok())));
        g.cfg_scale = scalar("cfg").and_then(serde_json::Value::as_f64);

        let mut settings = Vec::new();
        for (label, key) in [("Steps", "steps"), ("Sampler", "sampler_name"), ("Seed", "seed"), ("CFG", "cfg")] {
            if let Some(v) = scalar(key) {
                settings.push(format!("{label}: {}", plain(v)));
            }
        }
        let ckpt = |n: &serde_json::Value| {
            ["ckpt_name", "unet_name", "model_name"]
                .iter()
                .find_map(|k| n["inputs"].get(*k).filter(|v| v.is_string()).map(plain))
        };
        g.model = model_of(nodes_map, sampler_node, &ckpt).or_else(|| nodes_map.values().find_map(ckpt));
        if let Some(m) = &g.model {
            settings.push(format!("Model: {m}"));
        }
        g.settings = (!settings.is_empty()).then(|| settings.join(", "));
    }

    if g.prompt.is_empty() && g.settings.is_none() && g.nodes.is_empty() {
        return None;
    }
    if g.prompt.is_empty() && g.settings.is_none() {
        // Keep node-only workflows only when at least one node has a class_type.
        if !g.nodes.iter().any(|n| !n.name.is_empty()) {
            return None;
        }
    }
    Some(g)
}

fn model_of(
    nodes: &serde_json::Map<String, serde_json::Value>,
    sampler: &serde_json::Value,
    ckpt: &dyn Fn(&serde_json::Value) -> Option<String>,
) -> Option<String> {
    let mut at = link_id(&sampler["inputs"]["model"])?;
    for _ in 0..nodes.len() {
        let node = nodes.get(&at)?;
        if let Some(name) = ckpt(node) {
            return Some(name);
        }
        at = link_id(&node["inputs"]["model"])?;
    }
    None
}

fn saved_sampler<'a>(
    nodes: &'a serde_json::Map<String, serde_json::Value>,
    is_sampler: &dyn Fn(&serde_json::Value) -> bool,
) -> Option<&'a serde_json::Value> {
    let save = nodes.values().find(|n| n["class_type"].as_str().is_some_and(|c| c.contains("SaveImage")))?;
    let mut queue: VecDeque<&serde_json::Value> = [save].into();
    let mut seen = HashSet::new();
    while let Some(n) = queue.pop_front() {
        let Some(inputs) = n["inputs"].as_object() else { continue };
        for v in inputs.values() {
            let Some(id) = link_id(v) else { continue };
            if !seen.insert(id.clone()) {
                continue;
            }
            let Some(next) = nodes.get(&id) else { continue };
            if is_sampler(next) {
                return Some(next);
            }
            queue.push_back(next);
        }
    }
    None
}

fn link_id(link: &serde_json::Value) -> Option<String> {
    let id = link.as_array()?.first()?;
    id.as_str().map(str::to_string).or_else(|| id.as_u64().map(|n| n.to_string()))
}

fn texts(nodes: &serde_json::Map<String, serde_json::Value>, link: &serde_json::Value) -> Vec<String> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    text_of(nodes, link, &mut seen, 0, &mut out);
    out
}

fn text_of(
    nodes: &serde_json::Map<String, serde_json::Value>,
    link: &serde_json::Value,
    seen: &mut HashSet<(String, u64)>,
    depth: usize,
    out: &mut Vec<String>,
) {
    if let Some(s) = link.as_str() {
        let s = s.trim();
        if !s.is_empty() && !out.iter().any(|t| t == s) {
            out.push(s.to_string());
        }
        return;
    }
    let Some(id) = link_id(link) else { return };
    let slot = link.get(1).and_then(serde_json::Value::as_u64).unwrap_or(0);
    #[cfg(test)]
    WALKED.set(WALKED.get() + 1);
    if depth > 1000 || !seen.insert((id.clone(), slot)) {
        return;
    }
    let Some(inputs) = nodes.get(&id).and_then(|n| n["inputs"].as_object()) else { return };
    let own: Vec<&serde_json::Value> =
        ["text", "text_g", "text_l", "prompt"].iter().filter_map(|k| inputs.get(*k)).collect();
    if !own.is_empty() {
        for v in own {
            text_of(nodes, v, seen, depth + 1, out);
        }
        return;
    }
    if let (Some(pos), Some(neg)) = (inputs.get("positive"), inputs.get("negative")) {
        text_of(nodes, if slot == 1 { neg } else { pos }, seen, depth + 1, out);
        return;
    }
    let mut keys: Vec<&String> = inputs.keys().filter(|k| inputs[*k].is_array()).collect();
    keys.sort();
    for k in keys {
        text_of(nodes, &inputs[k], seen, depth + 1, out);
    }
}
