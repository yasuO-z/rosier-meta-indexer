//! Format-specific AI generation metadata parsers.

use super::{Generation, plain};

/// Formats a summary settings line from structured fields when the source
/// format does not provide one verbatim.
pub(super) fn build_settings_line(g: &Generation) -> Option<String> {
    let mut parts = Vec::new();
    if let Some(steps) = g.steps {
        parts.push(format!("Steps: {steps}"));
    }
    if let Some(sampler) = &g.sampler {
        parts.push(format!("Sampler: {sampler}"));
    }
    if let Some(cfg) = g.cfg_scale {
        parts.push(format!("CFG: {}", format_float(cfg)));
    }
    if let Some(seed) = g.seed {
        parts.push(format!("Seed: {seed}"));
    }
    if let Some(model) = &g.model {
        parts.push(format!("Model: {model}"));
    }
    if let Some(hash) = &g.model_hash {
        parts.push(format!("Model hash: {hash}"));
    }
    (!parts.is_empty()).then(|| parts.join(", "))
}

fn format_float(v: f64) -> String {
    if v.fract().abs() < f64::EPSILON { format!("{v:.1}") } else { v.to_string() }
}

fn json_str(obj: &serde_json::Value, key: &str) -> Option<String> {
    obj.get(key).and_then(|v| v.as_str()).map(str::trim).filter(|s| !s.is_empty()).map(str::to_string)
}

fn json_i64(obj: &serde_json::Value, key: &str) -> Option<i64> {
    let v = obj.get(key)?;
    v.as_i64()
        .or_else(|| v.as_u64().and_then(|u| i64::try_from(u).ok()))
        .or_else(|| v.as_str().and_then(|s| s.trim().parse().ok()))
}

fn json_f64(obj: &serde_json::Value, key: &str) -> Option<f64> {
    let v = obj.get(key)?;
    v.as_f64().or_else(|| v.as_str().and_then(|s| s.trim().parse().ok()))
}

fn join_json_array(v: Option<&serde_json::Value>, sep: &str) -> Option<String> {
    let v = v?;
    match v {
        serde_json::Value::Array(items) => {
            let parts: Vec<String> = items.iter().map(plain).filter(|s| !s.is_empty()).collect();
            (!parts.is_empty()).then(|| parts.join(sep))
        }
        serde_json::Value::String(s) => {
            let s = s.trim();
            (!s.is_empty()).then(|| s.to_string())
        }
        _ => None,
    }
}

/// Reads AUTOMATIC1111 / Forge / SD.Next parameters text.
pub(super) fn a1111(text: &str) -> Option<Generation> {
    let text = text.trim();
    let stripped =
        text.strip_prefix("parameters:").or_else(|| text.strip_prefix("Parameters:")).map_or(text, str::trim_start);
    let lines: Vec<&str> = stripped.lines().collect();
    let settings_at = lines.iter().rposition(|l| l.starts_with("Steps:"));
    let body = &lines[..settings_at.unwrap_or(lines.len())];
    let neg_at = body.iter().position(|l| l.starts_with("Negative prompt:"));
    let prompt = body[..neg_at.unwrap_or(body.len())].join("\n").trim().to_string();
    let negative = neg_at
        .map(|k| {
            let mut n = body[k..].join("\n");
            n.replace_range(.."Negative prompt:".len(), "");
            n.trim().to_string()
        })
        .filter(|n| !n.is_empty());
    if prompt.is_empty() && settings_at.is_none() {
        return None;
    }
    let settings_line = settings_at.map(|k| lines[k].trim().to_string());
    let mut g = Generation {
        tool: "AUTOMATIC1111".to_string(),
        prompt,
        negative,
        settings: settings_line.clone(),
        workflow_json: Some(text.to_string()),
        ..Default::default()
    };
    if let Some(line) = &settings_line {
        parse_a1111_settings(line, &mut g);
    }
    Some(g)
}

fn parse_a1111_settings(line: &str, g: &mut Generation) {
    for part in line.split(',') {
        let Some((k, v)) = part.split_once(':') else { continue };
        let (k, v) = (k.trim(), v.trim());
        if v.is_empty() {
            continue;
        }
        match k {
            "Steps" => g.steps = v.parse().ok(),
            "Sampler" => g.sampler = Some(v.to_string()),
            "CFG scale" => g.cfg_scale = v.parse().ok(),
            "Seed" => g.seed = v.parse().ok(),
            "Model" => g.model = Some(v.to_string()),
            "Model hash" => g.model_hash = Some(v.to_string()),
            "Batch size" => g.batch_size = v.parse().ok(),
            "Batch pos" => g.batch_pos = v.parse().ok(),
            "Hypernet" => g.hypernet = Some(v.to_string()),
            "Hypernet strength" => g.hypernet_str = v.parse().ok(),
            "aesthetic_score" | "Score" => g.aesthetic = v.parse().ok(),
            "Clip skip" => g.clip_skip = v.parse().ok(),
            "ENSD" => g.ensd = v.parse().ok(),
            _ => {}
        }
    }
}

/// Reads Stable Diffusion generic text format (`Width:` / `Height:` / `Seed:` on own lines).
pub(super) fn is_stable_diffusion(text: &str) -> bool {
    text.contains("\nWidth:") && text.contains("\nHeight:") && text.contains("\nSeed:")
}

pub(super) fn stable_diffusion(text: &str) -> Option<Generation> {
    let mut prompt = Vec::new();
    let mut negative = Vec::new();
    let mut other = Vec::new();
    let mut state = 0u8;
    let mut g = Generation {
        tool: "Stable Diffusion".to_string(),
        workflow_json: Some(text.to_string()),
        ..Default::default()
    };
    for line in text.lines() {
        let t = line.trim();
        if let Some(rest) = t.strip_prefix("Negative prompt:") {
            state = 2;
            let rest = rest.trim();
            if !rest.is_empty() {
                negative.push(rest);
            }
            continue;
        }
        if t.starts_with("Width:") {
            state = 1;
        } else if t.starts_with("Stable Diffusion model:") {
            state = 3;
            if let Some((_, v)) = t.split_once(':') {
                let m = v.trim();
                if !m.is_empty() {
                    g.model = Some(m.to_string());
                }
            }
        }
        match state {
            0 => prompt.push(line),
            1 => {
                other.push(t);
                for pair in t.split(',') {
                    let Some((k, v)) = pair.split_once(':') else { continue };
                    let (k, v) = (k.trim(), v.trim());
                    match k {
                        "Steps" => g.steps = v.parse().ok(),
                        "Sampler" => g.sampler = (!v.is_empty()).then(|| v.to_string()),
                        "Guidance Scale" => g.cfg_scale = v.parse().ok(),
                        "Seed" => g.seed = v.parse().ok(),
                        _ => {}
                    }
                }
            }
            2 => negative.push(line),
            _ => other.push(t),
        }
    }
    g.prompt = prompt.join("\n").trim().to_string();
    let neg = negative.join("\n").trim().to_string();
    g.negative = (!neg.is_empty()).then_some(neg);
    let settings = other.join(", ").trim().to_string();
    g.settings = (!settings.is_empty()).then_some(settings).or_else(|| build_settings_line(&g));
    if g.prompt.is_empty() && g.settings.is_none() { None } else { Some(g) }
}

/// Reads NovelAI metadata (`Description`, `Comment` JSON, optional `Source` hash).
pub(super) fn novelai(description: &str, comment: Option<&str>, source: Option<&str>) -> Option<Generation> {
    let c: Option<serde_json::Value> = comment.and_then(|c| serde_json::from_str(c).ok());
    let model_hash = source.and_then(first_hex8);
    let mut g = Generation {
        tool: "NovelAI".to_string(),
        prompt: description.trim().to_string(),
        model_hash,
        ..Default::default()
    };
    if let Some(c) = &c {
        g.steps = json_i64(c, "steps");
        g.sampler = json_str(c, "sampler");
        g.seed = json_i64(c, "seed");
        g.cfg_scale = json_f64(c, "scale");
        g.negative = json_str(c, "uc");
    }
    let mut settings = Vec::new();
    if let Some(c) = &c {
        for (label, key) in [("Steps", "steps"), ("Sampler", "sampler"), ("Seed", "seed"), ("Scale", "scale")] {
            if let Some(v) = c.get(key).filter(|v| !v.is_null()) {
                settings.push(format!("{label}: {}", plain(v)));
            }
        }
    }
    if let Some(hash) = &g.model_hash {
        settings.push(format!("Model hash: {hash}"));
    }
    g.settings = (!settings.is_empty()).then(|| settings.join(", "));
    let mut wf = Vec::new();
    if !g.prompt.is_empty() {
        wf.push(format!("Description: {}", g.prompt));
    }
    if let Some(s) = source {
        wf.push(format!("Source: {s}"));
    }
    if let Some(cm) = comment {
        wf.push(format!("Comment: {cm}"));
    }
    g.workflow_json = (!wf.is_empty()).then(|| wf.join("\n"));
    Some(g)
}

fn first_hex8(s: &str) -> Option<String> {
    let bytes = s.as_bytes();
    bytes.windows(8).find(|w| w.iter().all(u8::is_ascii_hexdigit)).map(|w| String::from_utf8_lossy(w).into_owned())
}

/// Reads InvokeAI legacy `Dream: "prompt" -s 20 -S 123 -C 7.5 -A k_lms` text.
pub(super) fn invokeai_dream(description: &str) -> Option<Generation> {
    let command = description.strip_prefix("Dream: ").unwrap_or(description).trim();
    if command.is_empty() {
        return None;
    }
    let mut g =
        Generation { tool: "InvokeAI".to_string(), workflow_json: Some(command.to_string()), ..Default::default() };
    let rest = if let Some(start) = command.find('"') {
        let after = &command[start + 1..];
        if let Some(end) = after.find('"') {
            g.prompt = after[..end].trim().to_string();
            &after[end + 1..]
        } else {
            g.prompt = after.trim().to_string();
            ""
        }
    } else {
        g.prompt = command.to_string();
        ""
    };
    let mut tokens = rest.split_whitespace();
    while let Some(arg) = tokens.next() {
        match arg {
            "-s" => g.steps = tokens.next().and_then(|v| v.parse().ok()),
            "-S" => g.seed = tokens.next().and_then(|v| v.parse().ok()),
            "-C" => g.cfg_scale = tokens.next().and_then(|v| v.parse().ok()),
            "-A" => g.sampler = tokens.next().map(str::to_string),
            _ => {}
        }
    }
    g.settings = build_settings_line(&g);
    Some(g)
}

/// Reads InvokeAI `sd-metadata` JSON.
pub(super) fn invokeai_sd_metadata(description: &str) -> Option<Generation> {
    let json = description.strip_prefix("sd-metadata: ").unwrap_or(description).trim();
    let root: serde_json::Value = serde_json::from_str(json).ok()?;
    let mut g = Generation {
        tool: "InvokeAI".to_string(),
        model_hash: json_str(&root, "model_hash"),
        workflow_json: Some(json.to_string()),
        ..Default::default()
    };
    if let Some(img) = root.get("image") {
        if let Some(p) = img.get("prompt") {
            match p {
                serde_json::Value::String(s) => g.prompt = s.trim().to_string(),
                serde_json::Value::Array(arr) => {
                    if let Some(first) = arr.first() {
                        g.prompt = json_str(first, "prompt")
                            .or_else(|| first.as_str().map(str::to_string))
                            .unwrap_or_default();
                    }
                }
                _ => {}
            }
        }
        g.steps = json_i64(img, "steps");
        g.cfg_scale = json_f64(img, "cfg_scale");
        g.seed = json_i64(img, "seed");
        g.sampler = json_str(img, "sampler");
    }
    g.settings = build_settings_line(&g);
    if g.prompt.is_empty() && g.settings.is_none() { None } else { Some(g) }
}

/// Reads InvokeAI v2+ `invokeai_metadata` JSON.
pub(super) fn invokeai_v2(description: &str) -> Option<Generation> {
    let json = description.strip_prefix("invokeai_metadata: ").unwrap_or(description).trim();
    let root: serde_json::Value = serde_json::from_str(json).ok()?;
    let mut g = Generation {
        tool: "InvokeAI".to_string(),
        prompt: json_str(&root, "positive_prompt").unwrap_or_default(),
        negative: json_str(&root, "negative_prompt"),
        steps: json_i64(&root, "steps"),
        cfg_scale: json_f64(&root, "cfg_scale"),
        seed: json_i64(&root, "seed"),
        sampler: json_str(&root, "scheduler"),
        workflow_json: Some(json.to_string()),
        ..Default::default()
    };
    g.settings = build_settings_line(&g);
    if g.prompt.is_empty() && g.settings.is_none() { None } else { Some(g) }
}

/// Reads EasyDiffusion metadata scattered across individual PNG text chunks.
pub(super) fn easy_diffusion(tags: &[(String, String)]) -> Option<Generation> {
    let get = |k: &str| tags.iter().find(|(key, _)| key == k).map(|(_, v)| v.as_str());
    let prompt = get("prompt").map_or_default(str::trim).to_string();
    let steps = get("num_inference_steps").and_then(|v| v.trim().parse().ok());
    let cfg_scale = get("guidance_scale").and_then(|v| v.trim().parse().ok());
    let seed = get("seed").and_then(|v| v.trim().parse().ok());
    let sampler = get("sampler_name").map(str::trim).filter(|s| !s.is_empty()).map(str::to_string);
    let model = get("use_stable_diffusion_model").map(str::trim).filter(|s| !s.is_empty()).map(str::to_string);
    if prompt.is_empty() && steps.is_none() && model.is_none() {
        return None;
    }
    let wf: Vec<String> = tags.iter().map(|(k, v)| format!("{k}: {v}")).collect();
    let mut g = Generation {
        tool: "EasyDiffusion".to_string(),
        prompt,
        negative: get("negative_prompt").map(str::trim).filter(|s| !s.is_empty()).map(str::to_string),
        steps,
        sampler,
        cfg_scale,
        seed,
        model,
        workflow_json: Some(wf.join("\n")),
        ..Default::default()
    };
    g.settings = build_settings_line(&g);
    Some(g)
}

/// Reads Fooocus JSON metadata.
pub(super) fn fooocus(data: &str) -> Option<Generation> {
    let json = data.strip_prefix("parameters: ").unwrap_or(data).trim();
    let root: serde_json::Value = serde_json::from_str(json).ok()?;
    fooocus_from_value(json, &root)
}

fn fooocus_from_value(raw: &str, root: &serde_json::Value) -> Option<Generation> {
    let mut g = Generation {
        tool: "Fooocus".to_string(),
        prompt: join_json_array(root.get("full_prompt"), "\n").unwrap_or_default(),
        negative: join_json_array(root.get("full_negative_prompt"), "\n"),
        steps: json_i64(root, "steps"),
        cfg_scale: json_f64(root, "guidance_scale"),
        seed: json_i64(root, "seed"),
        sampler: json_str(root, "sampler"),
        model: json_str(root, "base_model"),
        model_hash: json_str(root, "base_model_hash"),
        workflow_json: Some(raw.to_string()),
        ..Default::default()
    };
    g.settings = build_settings_line(&g);
    if g.prompt.is_empty() && g.settings.is_none() { None } else { Some(g) }
}

/// Reads FooocusMRE JSON metadata (stored in PNG `Comment` chunk).
pub(super) fn fooocus_mre(data: &str) -> Option<Generation> {
    let json = data.strip_prefix("Comment: ").unwrap_or(data).trim();
    let root: serde_json::Value = serde_json::from_str(json).ok()?;
    let mut prompt = json_str(&root, "prompt").unwrap_or_default();
    if let Some(real) = join_json_array(root.get("real_prompt"), ", ") {
        if !prompt.is_empty() {
            prompt.push_str(", ");
        }
        prompt.push_str(&real);
    }
    let mut negative = json_str(&root, "negative_prompt").unwrap_or_default();
    if let Some(real) = join_json_array(root.get("real_negative_prompt"), ", ") {
        if !negative.is_empty() {
            negative.push_str(", ");
        }
        negative.push_str(&real);
    }
    let mut g = Generation {
        tool: "FooocusMRE".to_string(),
        prompt,
        negative: (!negative.is_empty()).then_some(negative),
        steps: json_i64(&root, "steps"),
        cfg_scale: json_f64(&root, "cfg"),
        seed: json_i64(&root, "seed"),
        sampler: json_str(&root, "sampler"),
        model: json_str(&root, "base_model"),
        workflow_json: Some(json.to_string()),
        ..Default::default()
    };
    g.settings = build_settings_line(&g);
    if g.prompt.is_empty() && g.settings.is_none() { None } else { Some(g) }
}

/// Reads RuinedFooocus JSON metadata (falls back to regular Fooocus format).
pub(super) fn ruined_fooocus(data: &str) -> Option<Generation> {
    let json = data.strip_prefix("parameters: ").unwrap_or(data).trim();
    let root: serde_json::Value = serde_json::from_str(json).ok()?;
    if json_str(&root, "software").as_deref() == Some("RuinedFooocus") {
        let mut g = Generation {
            tool: "RuinedFooocus".to_string(),
            prompt: json_str(&root, "Prompt").unwrap_or_default(),
            negative: json_str(&root, "Negative"),
            steps: json_i64(&root, "steps"),
            cfg_scale: json_f64(&root, "cfg"),
            seed: json_i64(&root, "seed"),
            sampler: json_str(&root, "sampler_name"),
            model: json_str(&root, "base_model_name"),
            model_hash: json_str(&root, "base_model_hash"),
            workflow_json: Some(json.to_string()),
            ..Default::default()
        };
        g.settings = build_settings_line(&g);
        return if g.prompt.is_empty() && g.settings.is_none() { None } else { Some(g) };
    }
    fooocus_from_value(json, &root)
}

/// Reads SwarmUI / StableSwarm JSON metadata (`sui_image_params`).
pub(super) fn swarmui(data: &str) -> Option<Generation> {
    let json = data.strip_prefix("parameters: ").unwrap_or(data).trim();
    let root: serde_json::Value = serde_json::from_str(json).ok()?;
    let sui = root.get("sui_image_params")?;
    let mut g = Generation {
        tool: "SwarmUI".to_string(),
        prompt: json_str(sui, "prompt").unwrap_or_default(),
        negative: json_str(sui, "negativeprompt"),
        steps: json_i64(sui, "steps"),
        cfg_scale: json_f64(sui, "cfgscale"),
        seed: json_i64(sui, "seed"),
        sampler: json_str(sui, "sampler"),
        model: json_str(sui, "model"),
        workflow_json: Some(json.to_string()),
        ..Default::default()
    };
    g.settings = build_settings_line(&g);
    if g.prompt.is_empty() && g.settings.is_none() { None } else { Some(g) }
}
